const state = {
  view: "calendar",
  calendarView: "week",
  date: startOfDay(new Date()),
  entries: [],
  projects: [],
  timer: null,
  timerTick: null,
  lastEntry: null,
  toastTimeout: null,
  editingEntry: null,
  editingRunning: false,
  entrySaving: false,
  tasksRequestId: 0,
  entriesRequestId: 0,
  timerRequestId: 0,
  calendarTotalsRequestId: 0,
  calendarBoundaries: [],
  calendarColumns: [],
  updateCalendarShares: null,
  calendarPointer: null,
  suppressCalendarClick: null,
  positionCalendar: true,
};

const minimumBlockMinutes = 25;
const calendarViews = new Set(["day", "week", "workweek"]);
const projectColorIndexes = { sage: "0", blue: "1", amber: "2", plum: "3" };
const idleTitle = document.title;
const timerChannel = typeof BroadcastChannel === "function" ? new BroadcastChannel("chron.timer") : null;
let telegramPairId = null;

const $ = (selector) => document.querySelector(selector);
const elements = {
  title: $("#page-title"),
  timezone: $("#timezone-label"),
  timerCard: $(".timer-card"),
  timerState: $("#timer-state"),
  timerPulse: $("#timer-pulse"),
  timerElapsed: $("#timer-elapsed"),
  timerForm: $("#timer-form"),
  timerDescription: $("#timer-description"),
  timerEdit: $("#timer-edit"),
  timerProject: $("#timer-project"),
  timerToggle: $("#timer-toggle"),
  resumeButton: $("#resume-button"),
  calendarPanel: $("#calendar-panel"),
  reportsPanel: $("#reports-panel"),
  projectsPanel: $("#projects-panel"),
  settingsPanel: $("#settings-panel"),
  calendarHeading: $("#calendar-heading"),
  calendarPomodoros: $("#calendar-pomodoros"),
  calendarPomodoroButton: $("#calendar-pomodoro-button"),
  calendarHead: $("#calendar-head"),
  calendarBody: $("#calendar-body"),
  calendarScroll: $("#calendar-scroll"),
  entryDialog: $("#entry-dialog"),
  entryForm: $("#entry-form"),
  entryError: $("#entry-error"),
  projectDialog: $("#project-dialog"),
  projectForm: $("#project-form"),
  projectError: $("#project-error"),
  toast: $("#toast"),
};

function startOfDay(date) {
  return new Date(date.getFullYear(), date.getMonth(), date.getDate());
}

function addDays(date, count) {
  const result = new Date(date);
  result.setDate(result.getDate() + count);
  return startOfDay(result);
}

function mondayOf(date) {
  return addDays(date, (date.getDay() + 6) % 7 * -1);
}

function timestamp(date) {
  return date instanceof Date ? date.getTime() : Number(date);
}

function formatDuration(milliseconds, includeSeconds = false) {
  const seconds = Math.max(0, Math.floor(milliseconds / 1000));
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor(seconds % 3600 / 60);
  const remainder = seconds % 60;
  return [hours, minutes, ...(includeSeconds ? [remainder] : [])]
    .map((part) => String(part).padStart(2, "0"))
    .join(":");
}

function calendarEntryLabel(entry, elapsedMs) {
  const description = entry.description?.trim();
  if (description) return description;
  if (elapsedMs == null) return "End unavailable";
  const minutes = Math.floor(elapsedMs / 60000);
  if (minutes === 0 && elapsedMs > 0) return "<1m";
  if (minutes < 60) return `${minutes}m`;
  const hours = `${Math.floor(minutes / 60)}h`;
  return minutes % 60 ? `${hours} ${minutes % 60}m` : hours;
}

function formatClock(date) {
  return new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" }).format(date);
}

function formatDateHeading(date, view = state.calendarView) {
  if (view === "day") {
    return new Intl.DateTimeFormat(undefined, { weekday: "long", month: "long", day: "numeric", year: "numeric" }).format(date);
  }
  const monday = mondayOf(date);
  const lastDay = view === "workweek" ? 4 : 6;
  return new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric", year: "numeric" })
    .formatRange(monday, addDays(monday, lastDay));
}

function dateInputValue(date) {
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, "0")}-${String(date.getDate()).padStart(2, "0")}`;
}

function localInputValue(value) {
  if (value === null || value === undefined) return "";
  const date = new Date(Number(value));
  const local = new Date(date.getTime() - date.getTimezoneOffset() * 60000);
  return local.toISOString().slice(0, 16);
}

function fromLocalInput(value) {
  if (!value) return null;
  const time = new Date(value).getTime();
  return Number.isFinite(time) ? time : null;
}

function setText(element, value) {
  element.textContent = value;
}

function showToast(message, isError = false) {
  clearTimeout(state.toastTimeout);
  setText(elements.toast, message);
  elements.toast.classList.toggle("is-error", isError);
  elements.toast.hidden = false;
  state.toastTimeout = setTimeout(() => { elements.toast.hidden = true; }, 3400);
}

async function request(path, options = {}) {
  const method = options.method || "GET";
  const headers = {};
  if (method !== "GET") headers["Content-Type"] = "application/json";
  const response = await fetch(path, {
    method,
    headers,
    body: options.body === undefined ? undefined : JSON.stringify(options.body),
    signal: options.signal,
  });
  if (response.status === 204) {
    if (!response.ok) throw new Error(`Request failed (${response.status})`);
    return null;
  }
  if (options.html && response.ok) return response.text();
  const contentType = response.headers.get("content-type") || "";
  let result;
  if (contentType.includes("application/json")) {
    result = await response.json();
  } else {
    const message = (await response.text()).trim();
    result = message ? { error: message } : {};
  }
  if (!response.ok) {
    throw Object.assign(new Error(result.error || `Request failed (${response.status})`), { status: response.status });
  }
  return result;
}

function dateRange() {
  const firstDay = state.calendarView === "day" ? state.date : mondayOf(state.date);
  const dayCount = state.calendarView === "day" ? 1 : state.calendarView === "workweek" ? 5 : 7;
  const lastDay = addDays(firstDay, dayCount);
  return { firstDay, dayCount, start: firstDay.getTime(), end: lastDay.getTime() };
}

async function refreshEntries() {
  const requestId = ++state.entriesRequestId;
  const range = dateRange();
  try {
    const entries = await request(`/api/entries?start=${range.start}&end=${range.end}`);
    if (requestId !== state.entriesRequestId) return;
    state.entries = entries;
    renderCalendar();
    updateResumeEntry();
  } catch (error) {
    if (requestId === state.entriesRequestId) throw error;
  }
}

async function refreshTimer() {
  const requestId = ++state.timerRequestId;
  try {
    const timer = await request("/api/timer");
    if (requestId !== state.timerRequestId) return false;
    const changed = JSON.stringify(timer) !== JSON.stringify(state.timer);
    state.timer = timer;
    if (changed) renderProjectOptions(elements.timerProject, timer);
    renderTimer();
    if (changed) renderCalendar();
    return changed;
  } catch (error) {
    if (requestId === state.timerRequestId) throw error;
    return false;
  }
}

async function syncTimer() {
  try {
    updateTimerElapsed();
    if (await refreshTimer()) await refreshEntries();
  } catch (error) {
    showRequestError(error);
  }
}

function refreshAfterTimerChange() {
  timerChannel?.postMessage(null);
  return Promise.all([refreshTimer(), refreshEntries()]);
}

async function refreshProjects() {
  state.projects = await request("/api/projects");
  renderProjectFilters();
  renderProjectOptions(elements.timerProject, state.timer);
  renderProjectOptions($("#entry-project"), state.editingEntry);
  renderTimer();
  renderProjects();
  renderCalendar();
}

function renderProjectFilters() {
  for (const select of [$("#calendar-project-filter"), $("#pomodoro-project")]) {
    const selected = select.value;
    const selectedLabel = select.selectedOptions[0]?.textContent;
    select.replaceChildren(new Option("All projects", ""));
    for (const project of state.projects) {
      select.add(new Option(`${project.name}${project.archived ? " (archived)" : ""}`, String(project.id)));
    }
    if (selected && ![...select.options].some((option) => option.value === selected)) {
      select.add(new Option(selectedLabel || `Archived project (${selected})`, selected));
    }
    select.value = selected;
  }
}

function projectName(id) {
  if (id === null || id === undefined || id === "") return "No project";
  const project = state.projects.find((item) => String(item.id) === String(id));
  return project?.name || "Archived project";
}

function renderProjectOptions(select, entry) {
  const selected = select.value;
  select.replaceChildren(new Option("No project", ""));
  for (const project of state.projects) {
    if (!project.archived || project.id === entry?.project_id) {
      select.add(new Option(project.name + (project.archived ? " (archived)" : ""), String(project.id)));
    }
  }
  if (entry?.project_id != null && !state.projects.some((project) => project.id === entry.project_id)) {
    select.add(new Option(entry.project_name || projectName(entry.project_id), String(entry.project_id)));
  }
  if ([...select.options].some((option) => option.value === selected)) select.value = selected;
}

function renderTimer() {
  const running = Boolean(state.timer && state.timer.ended_at === null);
  elements.timerCard.classList.toggle("is-running", running);
  elements.timerPulse.classList.toggle("is-running", running);
  setText(elements.timerState, running ? "You’re on the clock" : "Timer stopped");
  elements.timerToggle.innerHTML = running
    ? '<span aria-hidden="true">■</span> Stop timer'
    : '<span aria-hidden="true">▶</span> Start timer';
  elements.timerDescription.hidden = running;
  elements.timerEdit.hidden = !running;
  elements.timerElapsed.hidden = !running;
  if (running) {
    elements.timerDescription.value = state.timer.description || "";
    setText($("#timer-summary"), state.timer.description || "No description");
    if (!elements.timerProject.disabled) elements.timerProject.value = String(state.timer.project_id ?? "");
  }
  updateTimerElapsed();
  elements.resumeButton.hidden = running || !state.lastEntry;
}

function updateTimerElapsed() {
  clearTimeout(state.timerTick);
  state.timerTick = null;
  const now = new Date();
  updateCalendarClock(now);
  let title = idleTitle;
  if (state.timer?.ended_at === null) {
    const elapsedMs = Math.max(0, now.getTime() - timestamp(state.timer.started_at));
    const elapsed = formatDuration(elapsedMs, true);
    setText(elements.timerElapsed, elapsed);
    title = `${elapsed} · ${idleTitle}`;
    state.timerTick = setTimeout(updateTimerElapsed, 1000 - (elapsedMs % 1000));
  }
  if (document.title !== title) document.title = title;
}

function updateResumeEntry() {
  const latest = state.entries
    .filter((entry) => entry.started_at !== null && entry.started_at !== undefined)
    .sort((left, right) => timestamp(right.started_at) - timestamp(left.started_at))[0];
  if (latest) state.lastEntry = latest;
  renderTimer();
}

function calendarDays() {
  const { firstDay, dayCount } = dateRange();
  return Array.from({ length: dayCount }, (_, index) => addDays(firstDay, index));
}

function clockMinute(date) {
  return date.getHours() * 60 + date.getMinutes() + date.getSeconds() / 60 + date.getMilliseconds() / 60000;
}

function calendarPeriods(start, end) {
  const offset = new Date(start).getTimezoneOffset();
  const starts = [start];
  if (new Date(end - 1).getTimezoneOffset() !== offset) {
    // Split at the first instant on the new offset. A wall-clock day can skip or repeat hours.
    let before = start;
    let after = end - 1;
    while (after - before > 1) {
      const middle = before + Math.floor((after - before) / 2);
      if (new Date(middle).getTimezoneOffset() === offset) before = middle;
      else after = middle;
    }
    starts.push(after);
  }
  return starts.map((first, index) => ({
    start: first, end: starts[index + 1] ?? end, firstMinute: clockMinute(new Date(first)), live: null,
  }));
}

function minuteInPeriod(time, period) {
  return period.firstMinute + (time - period.start) / 60000;
}

function runningTimeInRange(timer, start, end, now) {
  if (timer?.ended_at !== null) return 0;
  return Math.max(0, Math.min(now, end) - Math.max(timer.started_at, start));
}

function updateCalendarClock(now) {
  const time = now.getTime();
  const filter = $("#calendar-project-filter").value;
  const timer = state.timer;
  const timerMatchesFilter = !filter || String(timer?.project_id) === filter;
  const existing = elements.calendarBody.querySelector(".calendar-now");
  state.updateCalendarShares?.(time);
  let today;
  for (const day of state.calendarColumns) {
    const current = day.start <= time && time < day.end;
    day.heading.classList.toggle("is-today", current);
    if (current) today = day.column;
    if (Number.isFinite(day.completedMs)) {
      const live = timerMatchesFilter ? runningTimeInRange(timer, day.start, day.end, time) : 0;
      const label = formatDuration(day.completedMs + live, current && live > 0);
      if (day.totalLabel.textContent !== label) {
        setText(day.totalLabel, label);
        day.heading.setAttribute("aria-label", `${day.dateLabel}, ${label} tracked`);
      }
    }
    for (const period of day.periods) {
      if (timer?.ended_at === null && timerMatchesFilter
        && timer.started_at < period.end && time >= Math.max(timer.started_at, period.start)) {
        updateRunningSegment(day, period, timer, time);
      } else if (period.live) {
        period.live.segment.remove();
        period.live = null;
        layoutCalendarDay(day);
      }
    }
  }
  if (!today) {
    existing?.remove();
    return;
  }
  today.style.setProperty("--now", `${clockMinute(now) / 1440 * 100}%`);
  if (existing?.parentElement === today) return;
  const marker = existing || document.createElement("span");
  marker.className = "calendar-now";
  marker.setAttribute("aria-hidden", "true");
  today.append(marker);
}

function updateRunningSegment(day, period, entry, now) {
  const previous = period.live;
  const endMinute = minuteInPeriod(Math.min(now, period.end), period);
  const current = now < period.end;
  const label = calendarEntryLabel(entry, now - entry.started_at);
  if (!previous || previous.entry.id !== entry.id || previous.current !== current || previous.label !== label) {
    const clippedStart = Math.max(entry.started_at, period.start);
    const startMinute = minuteInPeriod(clippedStart, period);
    const live = { entry, label, clippedStart, startMinute, endMinute, layoutEnd: endMinute, current, running: true };
    // Keep the edit button focused as its label or portion of the timeline changes.
    live.segment = renderCalendarSegment(live, previous?.segment);
    period.live = live;
    if (!previous) {
      const next = day.items.find((item) => item.clippedStart > clippedStart);
      day.column.insertBefore(live.segment, next?.segment ?? null);
    }
    layoutCalendarDay(day);
  } else if (previous.layoutEnd !== endMinute) {
    const oldEnd = previous.layoutEnd;
    previous.layoutEnd = endMinute;
    if (calendarItems(day).some(({ startMinute }) => (startMinute < oldEnd) !== (startMinute < endMinute))) {
      layoutCalendarDay(day);
    }
  }
}

function calendarItems(day) {
  return day.items.concat(day.periods.map((period) => period.live).filter(Boolean));
}

function layoutCalendarDay(day) {
  const items = calendarItems(day).sort((left, right) => left.startMinute - right.startMinute);
  const laneEnds = [];
  for (const item of items) {
    const free = laneEnds.findIndex((end) => end <= item.startMinute);
    item.lane = free < 0 ? laneEnds.length : free;
    laneEnds[item.lane] = item.layoutEnd;
  }
  for (const { segment, lane } of items) {
    segment.style.left = `calc(${lane / laneEnds.length * 100}% + 3px)`;
    segment.style.width = `calc(${100 / laneEnds.length}% - 5px)`;
  }
}

function applyProjectColor(element, id) {
  const project = state.projects.find((item) => String(item.id) === String(id));
  const override = projectColorIndexes[project?.color];
  if (!override && project?.source_color) {
    element.dataset.projectColor = "source";
    element.style.setProperty("--source-project-color", project.source_color);
  } else {
    element.dataset.projectColor = override ?? String((id - 1) % 4);
  }
}

function renderCalendar() {
  cancelCalendarSelection();
  const days = calendarDays();
  const range = dateRange();
  setText(elements.calendarHeading, formatDateHeading(state.date));
  elements.calendarHead.replaceChildren();

  const spacer = document.createElement("div");
  spacer.className = "calendar-head-spacer";
  spacer.setAttribute("aria-hidden", "true");
  elements.calendarHead.append(spacer);

  const headingRow = document.createElement("div");
  headingRow.className = "day-heading-row";
  elements.calendarScroll.style.setProperty("--day-count", days.length);
  for (const day of days) {
    const heading = document.createElement("div");
    heading.className = "day-heading";
    const weekDay = document.createElement("span");
    weekDay.textContent = new Intl.DateTimeFormat(undefined, { weekday: "short" }).format(day);
    const dayDate = document.createElement("span");
    dayDate.className = "day-date";
    dayDate.textContent = String(day.getDate());
    const dayTotal = document.createElement("span");
    dayTotal.className = "day-total";
    dayTotal.textContent = "—";
    heading.append(weekDay, dayDate, dayTotal);
    headingRow.append(heading);
  }
  elements.calendarHead.append(headingRow);

  elements.calendarBody.replaceChildren();
  const timeLabels = document.createElement("div");
  timeLabels.className = "time-labels";
  for (let hour = 0; hour < 24; hour += 1) {
    const label = document.createElement("span");
    label.className = "time-label";
    label.textContent = hour === 0 ? "12 AM" : hour < 12 ? `${hour} AM` : hour === 12 ? "12 PM" : `${hour - 12} PM`;
    timeLabels.append(label);
  }

  const columns = document.createElement("div");
  columns.className = "day-columns";
  state.calendarColumns = days.map((day, index) => {
    const column = document.createElement("div");
    column.className = "day-column";
    column.dataset.date = dateInputValue(day);
    column.tabIndex = 0;
    column.setAttribute("role", "group");
    setCalendarKeyboardMinute(column, 540);
    columns.append(column);
    const start = day.getTime();
    const end = addDays(day, 1).getTime();
    const heading = headingRow.children[index];
    const dateLabel = new Intl.DateTimeFormat(undefined, { dateStyle: "full" }).format(day);
    heading.setAttribute("aria-label", `${dateLabel}, daily tracked total loading`);
    return {
      column, heading, dateLabel, totalLabel: heading.querySelector(".day-total"),
      start, end, periods: calendarPeriods(start, end), items: [],
    };
  });

  const events = [];
  const selectedProject = $("#calendar-project-filter").value;
  for (const entry of state.entries) {
    if (selectedProject && String(entry.project_id ?? "") !== selectedProject) continue;
    if (entry.started_at != null && (entry.ended_at != null || entry.id !== state.timer?.id)) {
      events.push({ entry, start: entry.started_at, end: entry.ended_at ?? entry.started_at, open: entry.ended_at == null });
    }
    if (entry.planned_start != null) {
      events.push({ entry, start: entry.planned_start, end: entry.planned_end ?? entry.planned_start, planned: true, open: entry.planned_end == null });
    }
  }

  for (const day of state.calendarColumns) {
    for (const event of events) {
      for (const period of day.periods) {
        const clippedStart = Math.max(event.start, period.start);
        const clippedEnd = Math.min(event.end, period.end);
        const hasAnchor = event.start === event.end && event.start >= period.start && event.start < period.end;
        if (clippedStart >= clippedEnd && !hasAnchor) continue;
        const startMinute = minuteInPeriod(clippedStart, period);
        const endMinute = minuteInPeriod(clippedEnd, period);
        const layoutEnd = Math.min(Math.max(endMinute, startMinute + minimumBlockMinutes), minuteInPeriod(period.end, period));
        const label = calendarEntryLabel(event.entry, event.open ? null : event.end - event.start);
        const item = { ...event, label, clippedStart, startMinute, endMinute, layoutEnd };
        item.segment = renderCalendarSegment(item);
        day.items.push(item);
      }
    }
    day.items.sort((left, right) => left.clippedStart - right.clippedStart);
    for (const item of day.items) day.column.append(item.segment);
    layoutCalendarDay(day);
  }

  const empty = document.createElement("p");
  empty.className = "empty-calendar";
  empty.textContent = "No entries in this period";
  elements.calendarBody.append(timeLabels, columns, empty);
  elements.calendarBody.dataset.rangeStart = String(range.start);
  void refreshCalendarTotals(days);
  updateCalendarClock(new Date());
  if (state.positionCalendar && timeLabels.offsetHeight) {
    const hour = Math.max(7, new Date().getHours() - 2);
    elements.calendarScroll.scrollTop = hour * timeLabels.offsetHeight / 24 - 12;
    state.positionCalendar = false;
  }
}

async function refreshCalendarTotals(days) {
  const requestId = ++state.calendarTotalsRequestId;
  const boundaries = [...days.map((day) => day.getTime()), addDays(days[days.length - 1], 1).getTime()];
  state.calendarBoundaries = boundaries;
  elements.calendarPomodoroButton.disabled = false;
  const projectId = $("#calendar-project-filter").value;
  void refreshCalendarShares(boundaries[0], boundaries.at(-1), projectId, requestId);
  const query = `boundaries=${encodeURIComponent(boundaries.join(","))}${projectId ? `&project_id=${encodeURIComponent(projectId)}` : ""}`;
  elements.calendarPomodoros.setAttribute("aria-busy", "true");
  setText(elements.calendarPomodoros, "— Pomodoros");
  try {
    const totals = await request(`/api/calendar-totals?${query}`);
    if (requestId !== state.calendarTotalsRequestId) return;
    // Reports carries whole seconds from each day, so the period total uses the same rounding.
    const focusSeconds = totals.reduce((seconds, milliseconds) => seconds + Math.floor(milliseconds / 1000), 0);
    const minutes = Number($("#pomodoro-session-minutes").defaultValue);
    const completed = Math.floor(focusSeconds / (minutes * 60));
    setText(elements.calendarPomodoros, `${completed} ${completed === 1 ? "Pomodoro" : "Pomodoros"} · ${minutes} min each`);
    state.calendarColumns.forEach((day, index) => { day.completedMs = totals[index]; });
    updateCalendarClock(new Date());
  } catch {
    if (requestId !== state.calendarTotalsRequestId) return;
    state.calendarColumns.forEach((day) => {
      day.heading.setAttribute("aria-label", `${day.dateLabel}, daily tracked total unavailable`);
    });
  } finally {
    if (requestId === state.calendarTotalsRequestId) {
      elements.calendarPomodoros.setAttribute("aria-busy", "false");
    }
  }
}

async function refreshCalendarShares(start, end, projectId, requestId) {
  const shares = $("#calendar-project-shares");
  state.updateCalendarShares = null;
  setText(shares, "Loading…");
  try {
    const { total_ms, projects } = await request(`/api/report?start=${start}&end=${end}`);
    if (requestId !== state.calendarTotalsRequestId) return;
    const timer = state.timer;
    const extraId = projectId ? Number(projectId) : timer?.project_id;
    if (extraId !== undefined && !projects.some((project) => project.project_id === extraId)) {
      projects.push({ project_id: extraId, project_name: projectName(extraId), duration_ms: 0 });
    }
    const rows = projects.filter((project) => !projectId || String(project.project_id) === projectId).map((project) => {
      const chip = document.createElement("span");
      chip.className = "project-share";
      const swatch = document.createElement("span");
      swatch.className = "project-swatch";
      if (project.project_id != null) applyProjectColor(swatch, project.project_id);
      const percent = document.createElement("strong");
      chip.append(swatch, `${project.project_name || "No project"} `, percent);
      return { project, chip, percent };
    });
    let lastLiveMs;
    function update(now) {
      const live = runningTimeInRange(timer, start, end, now);
      if (live === lastLiveMs) return;
      lastLiveMs = live;
      const total = total_ms + live;
      if (!total) {
        setText(shares, "No tracked time in this period");
        return;
      }
      for (const row of rows) {
        row.duration = row.project.duration_ms + (timer?.project_id === row.project.project_id ? live : 0);
        const label = `${Math.round(row.duration * 100 / total)}%`;
        if (row.percent.textContent !== label) setText(row.percent, label);
      }
      const chips = rows.filter((row) => row.duration || projectId)
        .sort((a, b) => b.duration - a.duration).map((row) => row.chip);
      if (chips.length !== shares.childElementCount || chips.some((chip, i) => chip !== shares.children[i])) {
        shares.replaceChildren(...chips);
      }
    }
    update(Date.now());
    if (timer) state.updateCalendarShares = update;
  } catch {
    if (requestId === state.calendarTotalsRequestId) setText(shares, "Project shares unavailable");
  }
}

function cancelCalendarSelection() {
  const selection = state.calendarPointer;
  if (selection?.pointerId != null && selection.column.hasPointerCapture?.(selection.pointerId)) {
    selection.column.releasePointerCapture(selection.pointerId);
  }
  selection?.preview.remove();
  state.calendarPointer = null;
}

function slotMinute(column, clientY) {
  const bounds = column.getBoundingClientRect();
  const minute = Math.max(0, Math.min(1439, (clientY - bounds.top) / bounds.height * 1440));
  return Math.floor(minute / 15) * 15;
}

function selectionTimes(dayValue, startMinute, endMinute) {
  const start = new Date(`${dayValue}T00:00:00`);
  start.setHours(Math.floor(startMinute / 60), startMinute % 60);
  const end = new Date(`${dayValue}T00:00:00`);
  end.setHours(Math.floor(endMinute / 60), endMinute % 60);
  const nextDay = addDays(new Date(`${dayValue}T00:00:00`), 1);
  const startMatches = dateInputValue(start) === dayValue && start.getHours() * 60 + start.getMinutes() === startMinute;
  const endMatches = endMinute === 1440
    ? end.getTime() === nextDay.getTime()
    : dateInputValue(end) === dayValue && end.getHours() * 60 + end.getMinutes() === endMinute;
  if (!startMatches || !endMatches) return null;
  return { start: start.getTime(), end: end.getTime() };
}

function showCalendarSelection(selection, endMinute) {
  const first = Math.min(selection.startMinute, endMinute);
  const last = Math.min(1440, Math.max(selection.startMinute, endMinute) + 15);
  selection.preview.style.top = `${first / 1440 * 100}%`;
  selection.preview.style.height = `${(last - first) / 1440 * 100}%`;
  selection.preview.hidden = false;
  selection.selectedStart = first;
  selection.selectedEnd = last;
}

function openCalendarSelection(dayValue, startMinute, endMinute, projectId = "") {
  const times = selectionTimes(dayValue, startMinute, endMinute);
  if (!times) {
    showToast("That local time does not exist because the clock changes.", true);
    return;
  }
  openEntryDialog(null, { ...times, projectId });
}

function formatCalendarMinute(minute) {
  return formatClock(new Date(2001, 0, 1, Math.floor(minute / 60), minute % 60));
}

function setCalendarKeyboardMinute(column, minute) {
  column.dataset.keyboardMinute = String(minute);
  const date = new Intl.DateTimeFormat(undefined, { dateStyle: "full" })
    .format(new Date(`${column.dataset.date}T00:00:00`));
  column.setAttribute("aria-label", `${date}, ${formatCalendarMinute(minute)} selected. Use the up and down arrow keys to choose a time, then Enter to create a one-hour entry.`);
}

function onCalendarPointerDown(event) {
  if (!event.isPrimary || event.pointerType === "touch" || event.button !== 0 || event.target.closest(".calendar-segment")) return;
  const column = event.target.closest(".day-column");
  if (!column || !elements.calendarBody.contains(column)) return;
  const preview = document.createElement("span");
  preview.className = "calendar-selection";
  preview.hidden = true;
  column.append(preview);
  const startMinute = slotMinute(column, event.clientY);
  state.calendarPointer = { pointerId: event.pointerId, column, dayValue: column.dataset.date, startMinute, selectedStart: startMinute, selectedEnd: startMinute + 15, preview, moved: false };
  column.focus({ preventScroll: true });
  try { column.setPointerCapture(event.pointerId); } catch { /* pointer may have already been canceled */ }
}

function onCalendarPointerMove(event) {
  const selection = state.calendarPointer;
  if (!selection || selection.pointerId !== event.pointerId) return;
  const endMinute = slotMinute(selection.column, event.clientY);
  if (endMinute !== selection.startMinute) selection.moved = true;
  if (selection.moved) showCalendarSelection(selection, endMinute);
}

function onCalendarPointerUp(event) {
  const selection = state.calendarPointer;
  if (!selection || selection.pointerId !== event.pointerId) return;
  const endMinute = slotMinute(selection.column, event.clientY);
  if (selection.moved) {
    showCalendarSelection(selection, endMinute);
    const { dayValue, selectedStart, selectedEnd } = selection;
    state.suppressCalendarClick = { x: event.clientX, y: event.clientY, time: Date.now() };
    cancelCalendarSelection();
    openCalendarSelection(dayValue, selectedStart, selectedEnd, activeFilteredProject());
  } else {
    cancelCalendarSelection();
  }
}

function onCalendarClick(event) {
  const suppressed = state.suppressCalendarClick;
  state.suppressCalendarClick = null;
  if (event.target.closest(".calendar-segment")) return;
  const column = event.target.closest(".day-column");
  if (!column) return;
  if (event.detail && suppressed && Date.now() - suppressed.time < 500
    && Math.abs(event.clientX - suppressed.x) < 4 && Math.abs(event.clientY - suppressed.y) < 4) return;
  const minute = slotMinute(column, event.clientY);
  openCalendarSelection(column.dataset.date, minute, Math.min(minute + 60, 1440), activeFilteredProject());
}

function activeFilteredProject() {
  const projectId = $("#calendar-project-filter").value;
  const project = state.projects.find((item) => String(item.id) === projectId);
  return project && !project.archived ? projectId : "";
}

function onCalendarKeyDown(event) {
  if (event.target.closest(".calendar-entry")) return;
  const column = event.target.closest(".day-column");
  if (!column) return;
  const minute = Number(column.dataset.keyboardMinute);
  if (event.key === "ArrowUp" || event.key === "ArrowDown") {
    const nextMinute = Math.max(0, Math.min(1425, minute + (event.key === "ArrowUp" ? -15 : 15)));
    setCalendarKeyboardMinute(column, nextMinute);
    event.preventDefault();
  } else if (event.key === "Home" || event.key === "End") {
    setCalendarKeyboardMinute(column, event.key === "Home" ? 0 : 1425);
    event.preventDefault();
  } else if (event.key === "Enter" || event.key === " ") {
    openCalendarSelection(column.dataset.date, minute, Math.min(minute + 60, 1440), activeFilteredProject());
    event.preventDefault();
  }
}

function renderCalendarSegment(event, segment = document.createElement("div")) {
  const { entry, label, clippedStart, startMinute, endMinute, layoutEnd, planned, running, current } = event;
  const description = entry.description?.trim();
  const start = new Date(clippedStart);
  segment.className = "calendar-segment";
  segment.classList.toggle("is-untitled", !description);
  segment.classList.toggle("is-running", Boolean(running));
  segment.classList.toggle("is-current", Boolean(current));
  segment.style.setProperty("--start", `${startMinute / 1440 * 100}%`);
  segment.style.setProperty("--end", `${layoutEnd / 1440 * 100}%`);
  segment.classList.toggle("near-midnight", startMinute < 18);

  const button = segment.firstElementChild || document.createElement("button");
  button.type = "button";
  button.className = `calendar-entry${planned ? " is-planned" : ""}`;
  if (entry.project_id != null) applyProjectColor(button, entry.project_id);
  const startLabel = formatClock(start);
  const endLabel = current ? "now" : formatCalendarMinute(Math.floor(endMinute));
  const title = document.createElement("span");
  title.className = "entry-title";
  title.textContent = label;
  if (description) {
    const detail = document.createElement("span");
    detail.className = "entry-detail";
    const timeSuffix = event.open ? " · End unavailable" : `–${endLabel}`;
    detail.textContent = ` · ${startLabel}${timeSuffix}`;
    title.append(detail);
  }
  const project = document.createElement("span");
  project.className = "entry-project";
  project.textContent = entry.project_name || entry.task_name || projectName(entry.project_id);
  button.replaceChildren(title, project);
  if (current) {
    const badge = document.createElement("span");
    badge.className = "entry-live";
    badge.textContent = description ? "Live" : `${label} · Live`;
    button.append(badge);
  }
  const timeLabel = event.open ? `started at ${startLabel}, end unavailable` : `${startLabel} to ${endLabel}`;
  const details = [event.open ? description : label, timeLabel, project.textContent].filter(Boolean).join(", ");
  button.title = `${planned ? "Planned" : "Tracked"}: ${details}`;
  button.setAttribute("aria-label", `${button.title}.${current ? " Live." : ""} Edit entry`);
  segment.onclick = () => openEntryDialog(entry);
  if (!button.parentElement) segment.append(button);
  return segment;
}

function setView(view) {
  state.view = view;
  const views = { calendar: elements.calendarPanel, reports: elements.reportsPanel, projects: elements.projectsPanel, settings: elements.settingsPanel };
  for (const [name, panel] of Object.entries(views)) panel.hidden = name !== view;
  document.querySelectorAll(".nav-item").forEach((button) => {
    button.classList.toggle("is-active", button.dataset.view === view);
    if (button.dataset.view === view) button.setAttribute("aria-current", "page");
    else button.removeAttribute("aria-current");
  });
  const titles = { calendar: "Calendar", reports: "Reports", projects: "Projects", settings: "Settings" };
  setText(elements.title, titles[view]);
  if (view === "reports") $("#report-form").requestSubmit();
  if (view === "projects") void refreshProjects().catch(showRequestError);
  if (view === "settings") void refreshTelegramSettings().catch(showTelegramError);
}

function showTelegramError(error) {
  const message = error instanceof Error ? error.message : String(error);
  setText($("#telegram-error"), message);
  $("#telegram-error").hidden = false;
}

function clearTelegramError() {
  $("#telegram-error").hidden = true;
  $("#telegram-error").textContent = "";
}

function renderTelegramSettings(settings) {
  const connected = Boolean(settings.chat);
  if (connected) {
    telegramPairId = null;
    delete $("#telegram-pair-step").dataset.url;
    $("#telegram-pair-step").hidden = true;
  }
  $("#telegram-connection").textContent = connected
    ? `Connected to ${settings.chat}`
    : "No Telegram bot is connected.";
  $("#telegram-pair-form").hidden = connected || Boolean($("#telegram-pair-step").dataset.url);
  $("#telegram-settings-form").hidden = !connected;
  $("#telegram-disconnect").hidden = !connected;
  $("#telegram-enabled").checked = Boolean(settings.enabled);
  $("#telegram-weekday").value = String(settings.weekday || 6);
  $("#telegram-time").value = settings.time || "09:00";
  $("#telegram-timezone").value = settings.timezone || Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
  $("#telegram-next").textContent = settings.next ? `Next recap: ${settings.next}` : "";
  $("#telegram-last").textContent = settings.last ? `Last delivery: ${settings.last}` : "";
}

async function refreshTelegramSettings() {
  clearTelegramError();
  renderTelegramSettings(await request("/api/telegram"));
}

function setupTelegramSettings() {
  $("#telegram-pair-form").addEventListener("submit", async (event) => {
    event.preventDefault();
    clearTelegramError();
    const form = event.currentTarget;
    const token = $("#telegram-token").value.trim();
    const button = form.querySelector("button[type=submit]");
    button.disabled = true;
    try {
      const { url, pair_id } = await request("/api/telegram/pair", { method: "POST", body: { token } });
      if (typeof url !== "string" || !url.startsWith("https://t.me/")
        || typeof pair_id !== "string" || !pair_id) {
        throw new Error("Telegram returned invalid pairing details");
      }
      telegramPairId = pair_id;
      $("#telegram-token").value = "";
      $("#telegram-open-bot").href = url;
      $("#telegram-pair-step").dataset.url = url;
      $("#telegram-pair-step").hidden = false;
      $("#telegram-pair-restart").hidden = false;
      form.hidden = true;
      $("#telegram-pair-status").textContent = "";
      $("#telegram-confirm-chat").hidden = true;
    } catch (error) {
      showTelegramError(error);
    } finally {
      button.disabled = false;
    }
  });
  $("#telegram-check-chat").addEventListener("click", async () => {
    clearTelegramError();
    const button = $("#telegram-check-chat");
    button.disabled = true;
    try {
      const { chat } = await request("/api/telegram/pair/check", { method: "POST", body: { pair_id: telegramPairId } });
      $("#telegram-pair-status").textContent = chat
        ? `Found private chat: ${chat}. Confirm to finish connecting.`
        : "No private chat found yet. Press Start in Telegram, then check again.";
      $("#telegram-confirm-chat").hidden = !chat;
    } catch (error) {
      showTelegramError(error);
    } finally {
      button.disabled = false;
    }
  });
  $("#telegram-confirm-chat").addEventListener("click", async () => {
    clearTelegramError();
    const button = $("#telegram-confirm-chat");
    button.disabled = true;
    try {
      await request("/api/telegram/pair/confirm", { method: "POST", body: { pair_id: telegramPairId } });
      telegramPairId = null;
      delete $("#telegram-pair-step").dataset.url;
      $("#telegram-pair-step").hidden = true;
      await refreshTelegramSettings();
    } catch (error) {
      showTelegramError(error);
    } finally {
      button.disabled = false;
    }
  });
  $("#telegram-pair-restart").addEventListener("click", () => {
    telegramPairId = null;
    delete $("#telegram-pair-step").dataset.url;
    $("#telegram-open-bot").removeAttribute("href");
    $("#telegram-pair-step").hidden = true;
    $("#telegram-pair-status").textContent = "";
    $("#telegram-confirm-chat").hidden = true;
    $("#telegram-pair-form").hidden = false;
    $("#telegram-token").value = "";
    clearTelegramError();
  });
  $("#telegram-settings-form").addEventListener("submit", async (event) => {
    event.preventDefault();
    clearTelegramError();
    const form = event.currentTarget;
    const button = form.querySelector("button[type=submit]");
    button.disabled = true;
    try {
      await request("/api/telegram", {
        method: "PUT",
        body: {
          enabled: $("#telegram-enabled").checked,
          weekday: Number($("#telegram-weekday").value),
          time: $("#telegram-time").value,
          timezone: $("#telegram-timezone").value.trim(),
        },
      });
      await refreshTelegramSettings();
      showToast("Telegram settings saved");
    } catch (error) {
      showTelegramError(error);
    } finally {
      button.disabled = false;
    }
  });
  $("#telegram-disconnect").addEventListener("click", async () => {
    clearTelegramError();
    const button = $("#telegram-disconnect");
    button.disabled = true;
    try {
      await request("/api/telegram", { method: "DELETE" });
      await refreshTelegramSettings();
      showToast("Telegram bot disconnected");
    } catch (error) {
      showTelegramError(error);
    } finally {
      button.disabled = false;
    }
  });
}

function setupRecoveryKey() {
  const dialog = $("#recovery-key-dialog");
  const key = $("#recovery-key-value");
  const errorMessage = $("#recovery-key-error");
  const printButton = $("#print-recovery-key");
  let requestController;

  function clearKey() {
    requestController?.abort();
    requestController = undefined;
    document.body.classList.remove("is-printing-recovery-key");
    key.textContent = "";
    printButton.disabled = true;
    errorMessage.hidden = true;
    errorMessage.textContent = "";
  }

  $("#show-recovery-key").addEventListener("click", async () => {
    clearKey();
    setText(key, "Loading…");
    dialog.showModal();
    const controller = new AbortController();
    requestController = controller;
    try {
      const recoveryKey = await request("/api/database/recovery-key", {
        method: "POST",
        body: {},
        signal: controller.signal,
      });
      if (controller.signal.aborted || !dialog.open) return;
      if (typeof recoveryKey !== "string" || !recoveryKey) throw new Error("Chron returned an invalid recovery key");
      setText(key, recoveryKey);
      printButton.disabled = false;
    } catch (error) {
      if (controller.signal.aborted || !dialog.open) return;
      key.textContent = "";
      errorMessage.textContent = error.message || "Could not load the recovery key";
      errorMessage.hidden = false;
    }
  });

  dialog.addEventListener("close", () => { if (!dialog.open) clearKey(); });
  printButton.addEventListener("click", () => {
    document.body.classList.add("is-printing-recovery-key");
    window.print();
  });
  function closeDialog() {
    clearKey();
    if (dialog.open) dialog.close();
  }
  window.addEventListener("afterprint", closeDialog);
  window.addEventListener("pagehide", closeDialog);
}

function changePeriod(delta) {
  state.date = addDays(state.date, delta * (state.calendarView === "day" ? 1 : 7));
  void refreshEntries().catch(showRequestError);
}

function showEntryError(message) {
  setText(elements.entryError, message);
  elements.entryError.hidden = false;
}

function clearEntryError() {
  elements.entryError.hidden = true;
  setText(elements.entryError, "");
}

function openEntryDialog(entry = null, selection = null) {
  clearEntryError();
  elements.entryForm.reset();
  state.editingEntry = entry;
  state.editingRunning = entry != null && entry.id === state.timer?.id;
  setText($("#tracked-time-hint"), state.editingRunning ? "leave End blank to keep running" : "leave blank for planned only");
  renderProjectOptions($("#entry-project"), entry);
  $("#entry-id").value = entry ? String(entry.id) : "";
  setText($("#entry-dialog-title"), entry ? "Edit entry" : "New entry");
  $("#delete-entry-button").hidden = !entry;
  if (entry) {
    $("#entry-description").value = entry.description || "";
    $("#entry-project").value = entry.project_id == null ? "" : String(entry.project_id);
    $("#entry-billable").checked = Boolean(entry.billable);
    $("#entry-start").value = localInputValue(entry.started_at);
    $("#entry-end").value = localInputValue(entry.ended_at);
    $("#entry-planned-start").value = localInputValue(entry.planned_start);
    $("#entry-planned-end").value = localInputValue(entry.planned_end);
    void loadTasks(entry.project_id, entry.task_id, entry.task_name);
  } else {
    const start = selection?.start ?? (() => {
      const now = new Date();
      now.setMinutes(Math.floor(now.getMinutes() / 15) * 15, 0, 0);
      return now.getTime();
    })();
    const end = selection?.end ?? start + 60 * 60 * 1000;
    $("#entry-start").value = localInputValue(start);
    $("#entry-end").value = localInputValue(end);
    const selectedProject = selection?.projectId && !state.projects.find((project) => String(project.id) === String(selection.projectId))?.archived
      ? selection.projectId : null;
    if (selectedProject) {
      $("#entry-project").value = String(selectedProject);
    }
    void loadTasks(selectedProject);
  }
  elements.entryDialog.showModal();
  $("#entry-description").focus();
}

async function loadTasks(projectId, selectedTaskId = null, selectedTaskName = null) {
  const requestId = ++state.tasksRequestId;
  const select = $("#entry-task");
  const renderOptions = (tasks) => {
    select.replaceChildren(new Option("No task", ""));
    for (const task of tasks.filter((item) => !item.archived)) select.add(new Option(task.name, String(task.id)));
    if (selectedTaskId != null && ![...select.options].some((option) => option.value === String(selectedTaskId))) {
      const current = new Option(selectedTaskName || "Existing task", String(selectedTaskId));
      current.label = `${current.text} (current)`;
      select.add(current);
    }
    select.value = selectedTaskId == null ? "" : String(selectedTaskId);
  };
  // Keep the draft selection available if the user saves while tasks are loading.
  renderOptions([]);
  if (projectId == null || projectId === "") {
    select.disabled = selectedTaskId == null;
    return;
  }
  select.disabled = true;
  try {
    const tasks = await request(`/api/tasks?project_id=${encodeURIComponent(projectId)}`);
    if (requestId !== state.tasksRequestId) return;
    renderOptions(tasks);
  } catch (error) {
    if (requestId !== state.tasksRequestId) return;
    if (selectedTaskId == null) showToast(error.message || "Could not load tasks", true);
  }
  select.disabled = false;
}

function entryPayload(form) {
  const data = new FormData(form);
  const id = String(data.get("id") || "");
  const taskId = $("#entry-task").value;
  const editing = state.editingEntry && String(state.editingEntry.id) === id ? state.editingEntry : null;
  const payload = {
    description: String(data.get("description") || "").trim(),
    project_id: data.get("project_id") ? Number(data.get("project_id")) : null,
    task_id: taskId ? Number(taskId) : null,
    started_at: fromLocalInput(data.get("started_at")),
    ended_at: fromLocalInput(data.get("ended_at")),
    planned_start: fromLocalInput(data.get("planned_start")),
    planned_end: fromLocalInput(data.get("planned_end")),
    billable: $("#entry-billable").checked,
  };
  if (editing) {
    const unchangedTimestamps = [
      ["started_at", "#entry-start"],
      ["ended_at", "#entry-end"],
      ["planned_start", "#entry-planned-start"],
      ["planned_end", "#entry-planned-end"],
    ];
    for (const [field, selector] of unchangedTimestamps) {
      if ($(selector).value === localInputValue(editing[field])) payload[field] = editing[field];
    }
    if ((data.get("project_id") || "") === (editing.project_id == null ? "" : String(editing.project_id))) {
      payload.project_id = editing.project_id;
    }
    if (state.editingRunning) {
      payload.expected_timer = editing;
      // The single-line input strips line breaks from resumed descriptions.
      if (data.get("description") === editing.description.replace(/[\r\n]/g, "")) {
        payload.description = editing.description;
      }
    }
  }
  return payload;
}

function validateEntry(payload) {
  const hasActual = payload.started_at !== null || payload.ended_at !== null;
  const hasPlanned = payload.planned_start !== null || payload.planned_end !== null;
  if (payload.expected_timer) {
    for (const input of elements.entryForm.querySelectorAll('input[type="datetime-local"]')) {
      if (input.value !== localInputValue(payload[input.name])) return "That local time does not exist because the clock changes.";
    }
  }
  if (payload.expected_timer && payload.ended_at === null) {
    if (payload.started_at === null) return "A running entry needs a start time.";
    if (payload.started_at > Date.now()) return "A running entry cannot start in the future.";
  } else if (hasActual) {
    if (payload.started_at === null || payload.ended_at === null) return "Tracked time needs both a start and an end.";
    if (payload.ended_at <= payload.started_at) return "The tracked end must be after its start.";
  } else if (!hasPlanned) return "Add tracked time or planned time.";
  if ((payload.planned_start === null) !== (payload.planned_end === null)) return "Planned time needs both a start and an end.";
  if (payload.planned_start !== null && payload.planned_end <= payload.planned_start) return "The planned end must be after its start.";
  return "";
}

async function saveEntry(event) {
  event.preventDefault();
  if (state.entrySaving) return;
  clearEntryError();
  const payload = entryPayload(elements.entryForm);
  const error = validateEntry(payload);
  if (error) return showEntryError(error);
  const id = $("#entry-id").value;
  state.entrySaving = true;
  const submitButton = elements.entryForm.querySelector("button[type='submit']");
  submitButton.disabled = true;
  try {
    await request(id ? `/api/entries/${encodeURIComponent(id)}` : "/api/entries", {
      method: id ? "PUT" : "POST",
      body: payload,
    });
    elements.entryDialog.close();
    state.editingEntry = null;
    await refreshAfterTimerChange();
    showToast(id ? "Entry updated" : "Entry added");
  } catch (failure) {
    if (failure.status === 409) void syncTimer();
    showEntryError(failure.message || "Could not save entry");
  } finally {
    state.entrySaving = false;
    submitButton.disabled = false;
  }
}

async function deleteEntry() {
  const id = $("#entry-id").value;
  if (!id || !window.confirm("Delete this time entry?")) return;
  try {
    await request(`/api/entries/${encodeURIComponent(id)}`, { method: "DELETE", body: {} });
    elements.entryDialog.close();
    await refreshAfterTimerChange();
    showToast("Entry deleted");
  } catch (error) {
    showEntryError(error.message || "Could not delete entry");
  }
}

function setTimerProject(id, projectId) {
  return request(`/api/timer/${encodeURIComponent(id)}/project`, { method: "PUT", body: { project_id: projectId } });
}

async function changeTimerProject() {
  if (!state.timer) return;
  elements.timerProject.disabled = true;
  elements.timerToggle.disabled = true;
  try {
    await setTimerProject(state.timer.id, elements.timerProject.value ? Number(elements.timerProject.value) : null);
    await refreshAfterTimerChange();
    showToast("Project updated");
  } catch (error) {
    await syncTimer();
    showRequestError(error);
  } finally {
    elements.timerProject.disabled = false;
    elements.timerToggle.disabled = false;
    renderTimer();
  }
}

async function toggleTimer(event) {
  event.preventDefault();
  try {
    if (state.timer && state.timer.ended_at == null) {
      state.lastEntry = state.timer;
      await request("/api/timer/stop", { method: "POST", body: { id: state.timer.id } });
      await refreshAfterTimerChange();
      showToast("Timer stopped");
      return;
    }
    await request("/api/timer", {
      method: "POST",
      body: {
        description: elements.timerDescription.value.trim(),
        project_id: elements.timerProject.value ? Number(elements.timerProject.value) : null,
      },
    });
    await refreshAfterTimerChange();
    showToast("Timer started");
  } catch (error) {
    if (error.status === 409) await Promise.all([refreshTimer(), refreshEntries()]).catch(showRequestError);
    showToast(error.message || "Could not update timer", true);
  }
}

async function resumeLastEntry() {
  if (!state.lastEntry) return;
  try {
    await request("/api/timer", {
      method: "POST",
      body: {
        description: state.lastEntry.description || "",
        project_id: state.lastEntry.project_id,
        task_id: state.lastEntry.task_id,
        billable: Boolean(state.lastEntry.billable),
      },
    });
    await refreshAfterTimerChange();
    showToast("Timer resumed");
  } catch (error) {
    if (error.status === 409) await Promise.all([refreshTimer(), refreshEntries()]).catch(showRequestError);
    showToast(error.message || "Could not resume timer", true);
  }
}

function showRequestError(error) {
  showToast(error.message || "Something went wrong", true);
}

function reportRange() {
  const startText = $("#report-start").value;
  const endText = $("#report-end").value;
  const start = new Date(`${startText}T00:00:00`).getTime();
  const end = addDays(new Date(`${endText}T00:00:00`), 1).getTime();
  if (!startText || !endText || startText > endText || !(start < end)) {
    showToast("Choose a valid date range", true);
    return null;
  }
  return { startText, endText, start, end };
}

function csvCell(value) {
  // Spreadsheets run text starting with these characters as a formula.
  const text = String(value ?? "").replace(/^[=+\-@\t\r]/, "'$&");
  return `"${text.replaceAll('"', '""')}"`;
}

function entriesCsv(entries, start, end) {
  const localTime = (time) => {
    const date = new Date(time);
    return `${dateInputValue(date)} ${date.toTimeString().slice(0, 8)}`;
  };
  const rows = entries
    .filter((entry) => entry.started_at !== null && entry.ended_at !== null && entry.started_at < end && entry.ended_at > start)
    .reverse()
    .map((entry) => {
      const from = Math.max(entry.started_at, start);
      const to = Math.min(entry.ended_at, end);
      return [localTime(from), localTime(to), formatDuration(to - from, true), entry.description,
        entry.project_name, entry.task_name, entry.billable ? "Yes" : "No"];
    });
  return [["Start", "End", "Duration", "Description", "Project", "Task", "Billable"], ...rows]
    .map((row) => `${row.map(csvCell).join(",")}\r\n`)
    .join("");
}

async function exportReport() {
  const range = reportRange();
  if (!range) return;
  const { startText, endText, start, end } = range;
  try {
    const entries = await request(`/api/entries?start=${start}&end=${end}`);
    const link = document.createElement("a");
    // Excel needs the byte order mark to read UTF-8.
    link.href = URL.createObjectURL(new Blob(["\ufeff", entriesCsv(entries, start, end)], { type: "text/csv" }));
    link.download = `chron-${startText}-to-${endText}.csv`;
    link.click();
    // Some browsers read the file after click() returns.
    setTimeout(() => URL.revokeObjectURL(link.href), 60000);
  } catch (error) {
    showRequestError(error);
  }
}

async function fetchReport(parameters, signal) {
  const html = await request(`/reports/results?${parameters}`, { html: true, signal });
  const template = document.createElement("template");
  template.innerHTML = html;
  template.content.querySelectorAll("script").forEach((script) => script.remove());
  return template.content;
}

function formatPomodoroDays(results, dates) {
  for (const day of results.querySelectorAll("time[data-report-day]")) {
    const date = new Date(Number(day.dataset.reportDay));
    day.dateTime = dateInputValue(date);
    day.textContent = dates.format(date);
  }
}

function setupCalendarPomodoroDialog() {
  const button = elements.calendarPomodoroButton;
  const dialog = $("#calendar-pomodoro-dialog");
  const results = $("#calendar-pomodoro-results");
  const status = $("#calendar-pomodoro-status");
  const project = $("#calendar-project-filter");
  let requestController;
  const setStatus = (message, visuallyHidden = false) => {
    status.classList.toggle("visually-hidden", visuallyHidden);
    setText(status, message);
  };

  dialog.addEventListener("close", () => {
    if (!dialog.open) requestController?.abort();
  });
  button.addEventListener("click", async () => {
    const boundaries = state.calendarBoundaries;
    const parameters = new URLSearchParams({
      start: boundaries[0],
      end: boundaries[boundaries.length - 1],
      boundaries: boundaries.join(","),
      session_minutes: $("#pomodoro-session-minutes").defaultValue,
    });
    if (project.value) parameters.set("project_id", project.value);
    requestController?.abort();
    const controller = new AbortController();
    requestController = controller;

    const projectName = project.selectedOptions[0].textContent;
    setText($("#calendar-pomodoro-context"), `${elements.calendarHeading.textContent} · ${projectName}`);
    results.replaceChildren();
    results.setAttribute("aria-busy", "true");
    setStatus("Loading daily Pomodoros…");
    if (!dialog.open) dialog.showModal();

    try {
      const fragment = await fetchReport(parameters, controller.signal);
      if (controller.signal.aborted || !dialog.open) return;
      const note = fragment.querySelector(".pomodoro-note");
      const table = fragment.querySelector(".table-wrap");
      if (!note || !table?.querySelector("table")) throw new Error("Daily Pomodoro report unavailable");
      formatPomodoroDays(table, new Intl.DateTimeFormat(undefined, { dateStyle: "medium" }));
      results.replaceChildren(note, table);
      setStatus("Daily Pomodoros loaded", true);
    } catch {
      if (!controller.signal.aborted && dialog.open) setStatus("Could not load daily Pomodoros.");
    } finally {
      if (requestController === controller) {
        results.setAttribute("aria-busy", "false");
        requestController = undefined;
      }
    }
  });
}

function renderProjects() {
  const list = $("#project-list");
  list.replaceChildren();
  if (state.projects.length === 0) {
    const empty = document.createElement("p");
    empty.className = "empty-projects";
    empty.textContent = "No projects yet. Add one to organize your time.";
    list.append(empty);
    return;
  }
  for (const project of state.projects) {
    const row = document.createElement("div");
    row.className = "project-row";
    const swatch = document.createElement("span");
    swatch.className = "project-swatch";
    applyProjectColor(swatch, project.id);
    swatch.setAttribute("aria-hidden", "true");
    const name = document.createElement("span");
    name.className = `project-name${project.archived ? " is-archived" : ""}`;
    name.textContent = project.name;
    const actions = document.createElement("div");
    actions.className = "project-row-actions";
    const edit = document.createElement("button");
    edit.type = "button";
    edit.className = "button button-quiet";
    edit.textContent = "Edit";
    edit.addEventListener("click", () => openProjectDialog(project));
    const archive = document.createElement("button");
    archive.type = "button";
    archive.className = "button button-quiet";
    archive.textContent = project.archived ? "Restore" : "Archive";
    archive.addEventListener("click", () => void toggleProjectArchive(project));
    actions.append(edit, archive);
    row.append(swatch, name, actions);
    list.append(row);
  }
}

function openProjectDialog(project = null) {
  elements.projectError.hidden = true;
  elements.projectForm.reset();
  $("#project-id").value = project ? String(project.id) : "";
  $("#project-name").value = project?.name || "";
  $("#project-color").value = project?.color || "";
  $("#project-archived-line").hidden = !project;
  $("#project-archived").checked = Boolean(project?.archived);
  setText($("#project-dialog-title"), project ? "Edit project" : "Add project");
  elements.projectDialog.showModal();
  $("#project-name").focus();
}

async function saveProject(event) {
  event.preventDefault();
  elements.projectError.hidden = true;
  const id = $("#project-id").value;
  const name = $("#project-name").value.trim();
  if (!name) {
    setText(elements.projectError, "Add a project name.");
    elements.projectError.hidden = false;
    return;
  }
  try {
    await request(id ? `/api/projects/${encodeURIComponent(id)}` : "/api/projects", {
      method: id ? "PUT" : "POST",
      body: { name, archived: $("#project-archived").checked, color: $("#project-color").value || null },
    });
    elements.projectDialog.close();
    await refreshProjects();
    showToast(id ? "Project updated" : "Project added");
  } catch (error) {
    setText(elements.projectError, error.message || "Could not save project");
    elements.projectError.hidden = false;
  }
}

async function toggleProjectArchive(project) {
  try {
    await request(`/api/projects/${encodeURIComponent(project.id)}`, {
      method: "PUT",
      body: { name: project.name, archived: !project.archived },
    });
    await refreshProjects();
    showToast(project.archived ? "Project restored" : "Project archived");
  } catch (error) {
    showRequestError(error);
  }
}

async function changeCalendarView(view) {
  if (!calendarViews.has(view)) return;
  state.calendarView = view;
  try { localStorage.setItem("chron.calendar-view", view); } catch { /* storage can be unavailable in private or restricted contexts */ }
  syncCalendarViewButtons();
  await refreshEntries();
}

function syncCalendarViewButtons() {
  document.querySelectorAll("[data-calendar-view]").forEach((button) => {
    const active = button.dataset.calendarView === state.calendarView;
    button.classList.toggle("is-selected", active);
    button.setAttribute("aria-pressed", String(active));
  });
}

function setupReports() {
  const weekStart = mondayOf(startOfDay(new Date()));
  $("#report-start").value = dateInputValue(weekStart);
  $("#report-end").value = dateInputValue(addDays(weekStart, 6));
  const reportForm = $("#report-form");
  const reportResults = $("#report-results");
  const reportStatus = $("#report-status");
  const reportType = $("#report-type");
  const pomodoroOptions = $("#pomodoro-options");
  let requestController;
  const updateReportOptions = () => {
    const showPomodoros = reportType.value === "pomodoros";
    pomodoroOptions.hidden = !showPomodoros;
    pomodoroOptions.disabled = !showPomodoros;
    $("#report-export").hidden = showPomodoros;
  };
  updateReportOptions();
  reportType.addEventListener("change", () => {
    updateReportOptions();
    reportForm.requestSubmit();
  });
  $("#report-export").addEventListener("click", exportReport);
  reportForm.addEventListener("submit", async (event) => {
    event.preventDefault();
    const range = reportRange();
    if (!range) return;
    const { start, end } = range;
    const parameters = new URLSearchParams({ start, end });
    if (reportType.value === "pomodoros") {
      const boundaries = [];
      for (let day = new Date(start); day.getTime() < end; day = addDays(day, 1)) {
        if (boundaries.length === 366) {
          showToast("Choose up to 366 days for a Pomodoro report", true);
          return;
        }
        boundaries.push(day.getTime());
      }
      boundaries.push(end);
      parameters.set("boundaries", boundaries.join(","));
      parameters.set("session_minutes", $("#pomodoro-session-minutes").value);
      parameters.set("daily_reset", $("#pomodoro-daily-reset").checked);
      const projectId = $("#pomodoro-project").value;
      if (projectId) parameters.set("project_id", projectId);
    }
    requestController?.abort();
    const controller = new AbortController();
    requestController = controller;

    reportForm.classList.add("is-loading");
    reportResults.setAttribute("aria-busy", "true");
    reportStatus.textContent = "Loading report";

    try {
      const fragment = await fetchReport(parameters, controller.signal);
      if (controller.signal.aborted) return;
      const range = fragment.querySelector("#report-range");
      if (!range) throw new Error("Could not display report");
      const rangeStart = Number(range.dataset.start);
      const rangeEnd = Number(range.dataset.end);
      const dates = new Intl.DateTimeFormat(undefined, { dateStyle: "medium" });
      if (Number.isFinite(rangeStart) && Number.isFinite(rangeEnd) && rangeEnd > rangeStart) {
        range.textContent = `${dates.format(new Date(rangeStart))} – ${dates.format(new Date(rangeEnd - 1))}`;
      }
      formatPomodoroDays(fragment, dates);
      reportResults.replaceChildren(fragment);
      reportStatus.textContent = "Report updated";
    } catch (error) {
      if (controller.signal.aborted) return;
      reportStatus.textContent = "Report could not be loaded";
      showRequestError(error);
    } finally {
      if (requestController === controller) {
        reportForm.classList.remove("is-loading");
        reportResults.setAttribute("aria-busy", "false");
        requestController = undefined;
      }
    }
  });
}

async function initialize() {
  elements.timezone.textContent = Intl.DateTimeFormat().resolvedOptions().timeZone || "Local timezone";
  try {
    const savedView = localStorage.getItem("chron.calendar-view");
    if (calendarViews.has(savedView)) state.calendarView = savedView;
  } catch { /* storage can be unavailable in private or restricted contexts */ }
  syncCalendarViewButtons();
  setupReports();
  setupCalendarPomodoroDialog();
  setupTelegramSettings();
  setupRecoveryKey();
  document.querySelectorAll(".nav-item").forEach((button) => button.addEventListener("click", () => setView(button.dataset.view)));
  $("#new-entry-button").addEventListener("click", () => openEntryDialog());
  $("#previous-period").addEventListener("click", () => changePeriod(-1));
  $("#next-period").addEventListener("click", () => changePeriod(1));
  $("#today-button").addEventListener("click", () => {
    state.date = startOfDay(new Date());
    state.positionCalendar = true;
    void refreshEntries().catch(showRequestError);
  });
  document.querySelectorAll("[data-calendar-view]").forEach((button) => button.addEventListener("click", () => void changeCalendarView(button.dataset.calendarView).catch(showRequestError)));
  $("#calendar-project-filter").addEventListener("change", () => renderCalendar());
  elements.calendarBody.addEventListener("pointerdown", onCalendarPointerDown);
  elements.calendarBody.addEventListener("pointermove", onCalendarPointerMove);
  elements.calendarBody.addEventListener("pointerup", onCalendarPointerUp);
  elements.calendarBody.addEventListener("pointercancel", cancelCalendarSelection);
  elements.calendarBody.addEventListener("lostpointercapture", cancelCalendarSelection);
  elements.calendarBody.addEventListener("click", onCalendarClick);
  elements.calendarBody.addEventListener("keydown", onCalendarKeyDown);
  elements.timerForm.addEventListener("submit", toggleTimer);
  elements.timerEdit.addEventListener("click", () => openEntryDialog(state.timer));
  elements.timerProject.addEventListener("change", changeTimerProject);
  elements.resumeButton.addEventListener("click", () => void resumeLastEntry());
  elements.entryForm.addEventListener("submit", (event) => void saveEntry(event));
  $("#entry-project").addEventListener("change", (event) => {
    const task = state.editingRunning && !$("#entry-end").value ? $("#entry-task").selectedOptions[0] : null;
    void loadTasks(event.target.value, task?.value || null, task?.text);
  });
  $("#delete-entry-button").addEventListener("click", () => void deleteEntry());
  elements.projectForm.addEventListener("submit", (event) => void saveProject(event));
  $("#new-project-button").addEventListener("click", () => openProjectDialog());
  document.querySelectorAll("[data-close-dialog]").forEach((button) => button.addEventListener("click", () => button.closest("dialog").close()));
  document.querySelectorAll("dialog").forEach((dialog) => dialog.addEventListener("click", (event) => {
    if (event.target === dialog) dialog.close();
  }));
  timerChannel?.addEventListener("message", syncTimer);
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) void syncTimer();
  });

  try {
    await Promise.all([refreshProjects(), refreshTimer(), refreshEntries()]);
  } catch (error) {
    showRequestError(error);
  }
  setInterval(syncTimer, 5000);
}

void initialize();

import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { resolve } from "node:path";

const args = new Map();
for (let index = 2; index < process.argv.length; index += 1) {
  const [key, inlineValue] = process.argv[index].split("=", 2);
  if (key.startsWith("--")) args.set(key.slice(2), inlineValue ?? process.argv[++index]);
}

const baseURL = args.get("url") || process.env.CHRON_URL || "http://127.0.0.1:8080";
const executablePath = args.get("executable") || process.env.CHROME_EXECUTABLE;
const playwrightModule = args.get("playwright-module") || process.env.PLAYWRIGHT_MODULE || "playwright";
const require = createRequire(import.meta.url);
const { chromium } = require(playwrightModule);
const browser = await chromium.launch({
  headless: true,
  ...(executablePath ? { executablePath: resolve(executablePath) } : {}),
});

const context = await browser.newContext({ timezoneId: "America/New_York", locale: "en-US" });
const page = await context.newPage();
page.setDefaultTimeout(5000);

async function calendarPoint(column, minutes) {
  const box = await column.boundingBox();
  assert.ok(box, "expected a visible calendar column");
  return { x: box.x + box.width / 2, y: box.y + box.height * minutes / 1440 };
}

async function checkCalendarCards() {
  const fixture = await browser.newContext({ timezoneId: "America/New_York", locale: "en-US" });
  const calendar = await fixture.newPage();
  calendar.setDefaultTimeout(5000);
  const start = Date.parse("2026-12-10T23:30:25.123-05:00");
  const afterMidnight = Date.parse("2026-12-11T00:01:00-05:00");
  const project = { id: 1, name: "Blue", archived: false };
  const entry = (id, description, from, to) => ({
    id, description, project_id: project.id, project_name: project.name,
    started_at: start + from * 60000, ended_at: to === null ? null : start + to * 60000,
  });
  const named = entry(1, "Narrow entry with a long description", -60, -59);
  const blank = { ...entry(2, "  ", -60, -58), planned_start: start - 240 * 60000, planned_end: start - 120 * 60000 };
  const upcoming = entry(3, "Upcoming overlap", 5, 15);
  const active = { ...entry(4, "Running timer", 0, null), project_id: null, project_name: null, task_id: 7, task_name: "Review" };
  const partialPlan = { ...entry(5, "", -300, -270), planned_start: start - 360 * 60000, planned_end: null };
  let stopAt = start + 90 * 60000;
  await calendar.clock.install({ time: new Date(start - 60000) });
  await calendar.route("**/api/projects", (route) => route.fulfill({ json: [project] }));
  await calendar.route("**/api/tasks?*", (route) => route.fulfill({ json: [] }));
  await calendar.route("**/api/timer", (route) => route.fulfill({ json: active.ended_at === null ? active : null }));
  await calendar.route("**/api/timer/stop", (route) => {
    active.ended_at = stopAt;
    return route.fulfill({ json: active });
  });
  await calendar.route(/\/api\/entries\?start=/, (route) => route.fulfill({ json: [named, blank, upcoming, active, partialPlan] }));
  await calendar.goto(baseURL);
  await calendar.clock.pauseAt(new Date(start));
  const card = (name) => calendar.getByRole("button", { name });
  const compact = card(/Tracked: Narrow entry/);
  const unnamed = card(/^Tracked: 2m/);
  assert.equal(await card(/^Planned: started at .*end unavailable/).innerText(), "End unavailable");
  for (const width of [390, 1280]) {
    await calendar.setViewportSize({ width, height: 800 });
    await compact.waitFor();
    assert.equal(await compact.innerText(), named.description);
    assert.equal(await unnamed.innerText(), "2m");
    assert.equal(await card(/^Planned: 2h,/).locator(".entry-title").innerText(), "2h");
    assert.match(await unnamed.getAttribute("title"), /2m.*10:30\s+PM to 10:32\s+PM, Blue/);
    const fits = await compact.evaluate((button) => {
      const title = button.querySelector(".entry-title");
      const row = title.getBoundingClientRect();
      const bounds = button.getBoundingClientRect();
      return row.height > 0 && row.top >= bounds.top && row.bottom <= bounds.bottom
        && title.scrollWidth > title.clientWidth && getComputedStyle(title).textOverflow === "ellipsis";
    });
    assert.ok(fits, `short card at ${width}px`);
  }

  const live = calendar.locator(".calendar-segment.is-current");
  const button = live.getByRole("button");
  const badge = live.getByText("Live", { exact: true });
  const measure = () => live.evaluate((segment) => {
    const column = segment.parentElement;
    const rect = segment.getBoundingClientRect();
    const line = column.querySelector(".calendar-now").getBoundingClientRect();
    return { gap: Math.abs(rect.bottom - line.top), height: rect.height, left: rect.left };
  });
  await badge.waitFor();
  const initial = await measure();
  assert.ok(initial.height < 1 && initial.gap < 1);
  await button.press("Enter");
  const editor = calendar.getByRole("dialog", { name: "Edit entry" });
  const task = editor.locator("#entry-task");
  assert.equal(await task.inputValue(), String(active.task_id));
  await task.selectOption("");
  await editor.locator("#entry-project").selectOption(String(project.id));
  await calendar.waitForFunction(() => !document.querySelector("#entry-task").disabled);
  assert.equal(await task.inputValue(), "");
  await editor.getByRole("button", { name: "Cancel" }).click();
  await button.focus();
  const upcomingLeft = () => card(/Tracked: Upcoming overlap/).evaluate((b) => b.getBoundingClientRect().left);
  assert.equal(await upcomingLeft(), (await measure()).left);
  await calendar.clock.fastForward(6 * 60000);
  assert.notEqual(await upcomingLeft(), (await measure()).left);
  assert.ok(await button.evaluate((b) => b === document.activeElement));
  const yesterday = calendar.locator('.day-column[data-date="2026-12-10"]');
  const scroll = calendar.locator("#calendar-scroll");
  const scrollTop = await scroll.evaluate((node) => {
    node.scrollIntoView({ block: "start" });
    node.scrollTop = node.scrollHeight;
    return node.scrollTop;
  });
  const from = await calendarPoint(yesterday, 21 * 60);
  const to = await calendarPoint(yesterday, 21 * 60 + 30);
  await calendar.mouse.move(from.x, from.y);
  await calendar.mouse.down();
  await calendar.mouse.move(to.x, to.y);
  await calendar.clock.fastForward(16 * 60000);
  assert.ok(await calendar.locator(".calendar-selection").isVisible());
  assert.equal(await scroll.evaluate((node) => node.scrollTop), scrollTop);
  await calendar.mouse.up();
  await calendar.getByRole("dialog", { name: "New entry" }).getByRole("button", { name: "Cancel" }).click();
  await badge.waitFor({ state: "hidden" });
  assert.equal(await button.innerText(), active.description);
  const grown = await measure();
  assert.ok(grown.height > 20 && grown.gap < 1);

  const filter = calendar.getByRole("combobox", { name: "Project filter" });
  await filter.selectOption(String(project.id));
  assert.equal(await live.count(), 0);
  await filter.selectOption("");
  assert.ok((await measure()).gap < 1);

  // A suspended tab receives no ticks while the wall clock crosses midnight.
  active.description = "";
  await calendar.clock.setSystemTime(new Date(afterMidnight));
  await calendar.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  const tomorrow = calendar.locator('.day-column[data-date="2026-12-11"]');
  await tomorrow.getByText("30m · Live", { exact: true }).waitFor();
  assert.ok((await measure()).gap < 1);
  const olderRunningCard = yesterday.locator(".is-running .calendar-entry");
  assert.equal(await olderRunningCard.locator(".entry-title").innerText(), "30m");
  await olderRunningCard.focus();
  await calendar.clock.fastForward(stopAt - afterMidnight);
  assert.equal(await olderRunningCard.locator(".entry-title").innerText(), "1h 30m");
  assert.ok(await olderRunningCard.evaluate((b) => b === document.activeElement));
  assert.equal(await button.locator(".entry-title").innerText(), "1h 30m");
  assert.ok(await olderRunningCard.evaluate((b) =>
    Math.abs(b.getBoundingClientRect().bottom - b.closest(".day-column").getBoundingClientRect().bottom) < 1));
  await calendar.getByRole("button", { name: "Stop timer" }).click();
  const firstCard = card(/^Tracked: 1h 30m, 11:30\s+PM to 12:00\s+AM/);
  const secondCard = card(/^Tracked: 1h 30m, 12:00\s+AM to 1:00\s+AM/);
  await secondCard.waitFor();
  assert.equal(await firstCard.locator(".entry-title").innerText(), "1h 30m");
  assert.equal(await secondCard.locator(".entry-title").innerText(), "1h 30m");
  assert.equal(await live.count(), 0);

  for (const [before, nextHour] of [["2026-03-08T01:50:00-05:00", 3], ["2026-11-01T01:50:00-04:00", 1]]) {
    active.started_at = Date.parse(before);
    active.ended_at = null;
    await calendar.clock.setSystemTime(new Date(active.started_at));
    await calendar.reload();
    await live.locator(".entry-live").waitFor();
    await calendar.clock.fastForward(1000);
    assert.equal(await button.innerText(), "<1m · Live");
    await calendar.clock.fastForward(20 * 60000 - 1000);
    assert.equal(await calendar.locator(".is-current .entry-live").innerText(), "20m · Live");
    const portions = await calendar.locator(".calendar-segment.is-running").evaluateAll((segments) =>
      segments.map((segment) => {
        const column = segment.parentElement.getBoundingClientRect();
        const bounds = segment.getBoundingClientRect();
        return { minute: (bounds.top - column.top) / column.height * 1440, duration: bounds.height / column.height * 1440 };
      }));
    assert.deepEqual(portions.map((part) => Math.round(part.minute)), [110, nextHour * 60]);
    assert.ok(portions.every((part) => Math.abs(part.duration - 10) < 0.1), JSON.stringify(portions));
    assert.ok((await measure()).gap < 1);
    assert.equal(await calendar.locator("#timer-elapsed").innerText(), "00:20:00");
    stopAt = active.started_at + 20 * 60000;
    await calendar.getByRole("button", { name: "Stop timer" }).click();
    await card(/Tracked: 20m, 1:50\s+AM to 2:00\s+AM/).waitFor();
    await card(new RegExp(`Tracked: 20m, ${nextHour}:00\\s+AM to ${nextHour}:10\\s+AM`)).waitFor();
    assert.equal(await calendar.locator(".calendar-segment.is-running").count(), 0);
  }
  await fixture.close();
}

try {
  await page.emulateMedia({ colorScheme: "dark" });
  await page.goto(baseURL, { waitUntil: "domcontentloaded" });
  await page.getByRole("heading", { name: "Calendar" }).waitFor();
  await page.getByText("Saved on this device").waitFor();
  assert.equal(await page.title(), "Chron");
  const iconURL = await page.locator('link[rel="icon"]').evaluate((link) => link.href);
  assert.equal(new URL(iconURL).origin, new URL(baseURL).origin);
  const icon = await page.request.get(iconURL);
  assert.equal(icon.status(), 200);
  assert.equal(icon.headers()["content-type"], "image/svg+xml");
  assert.match(await icon.text(), /^<svg\b/);

  const theme = page.getByRole("combobox", { name: "Theme", exact: true });
  const root = page.locator("html");
  const background = () => root.evaluate((node) => getComputedStyle(node).backgroundColor);
  assert.equal(await theme.inputValue(), "system");
  const darkBackground = await background();
  await theme.selectOption("light");
  const lightBackground = await background();
  assert.notEqual(lightBackground, darkBackground);
  await page.reload();
  assert.equal(await theme.inputValue(), "light");
  assert.equal(await background(), lightBackground);
  await page.emulateMedia({ colorScheme: "light" });
  await theme.selectOption("dark");
  await page.reload();
  assert.equal(await theme.inputValue(), "dark");
  assert.equal(await background(), darkBackground);
  await theme.selectOption("system");
  assert.equal(await root.getAttribute("data-theme"), null);
  assert.equal(await background(), lightBackground);
  await page.emulateMedia({ colorScheme: "dark" });
  assert.equal(await background(), darkBackground);
  assert.ok(await root.evaluate((node) => parseFloat(getComputedStyle(node).fontSize) >= 16));
  await page.waitForFunction(() => document.querySelector("#calendar-body .calendar-now")
    && document.querySelector("#calendar-scroll").scrollTop > 0);

  await page.setViewportSize({ width: 390, height: 800 });
  assert.equal(await theme.isVisible(), true);
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  const calendarScroll = page.locator("#calendar-scroll");
  const dayAlignment = await calendarScroll.evaluate((node) => {
    node.scrollLeft = 140;
    const heading = node.querySelector(".day-heading").getBoundingClientRect();
    const column = node.querySelector(".day-column").getBoundingClientRect();
    return { scroll: node.scrollLeft, offset: Math.abs(heading.left - column.left) };
  });
  assert.ok(dayAlignment.scroll > 0 && dayAlignment.offset < 1, JSON.stringify(dayAlignment));
  await calendarScroll.evaluate((node) => { node.scrollLeft = 0; });
  await page.getByRole("button", { name: "New entry" }).click();
  const mobileEditor = page.getByRole("dialog", { name: "New entry" });
  const saveBounds = await mobileEditor.getByRole("button", { name: "Save entry" }).boundingBox();
  const editorBounds = await mobileEditor.boundingBox();
  assert.ok(saveBounds && editorBounds && saveBounds.y + saveBounds.height <= editorBounds.y + editorBounds.height);
  await mobileEditor.getByLabel("Start", { exact: true }).nth(0).fill("");
  await mobileEditor.getByLabel("End", { exact: true }).nth(0).fill("");
  await mobileEditor.getByRole("button", { name: "Save entry" }).click();
  await mobileEditor.getByText("Add tracked time or planned time.").waitFor();
  await mobileEditor.getByRole("button", { name: "Close", exact: true }).click();
  await page.setViewportSize({ width: 701, height: 800 });
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  await page.setViewportSize({ width: 1280, height: 800 });

  const secondProject = await page.request.post(new URL("/api/projects", baseURL).href, {
    data: { name: "Second timer project" },
  });
  assert.equal(secondProject.status(), 201);
  const destination = await secondProject.json();
  await page.getByRole("button", { name: "Projects" }).click();
  await page.getByRole("button", { name: "Add project" }).click();
  await page.getByLabel("Name", { exact: true }).fill("Browser check project");
  await page.getByRole("button", { name: "Save project" }).click();
  const projectRow = page.locator(".project-row").filter({ hasText: "Browser check project" });
  await projectRow.waitFor();
  const projectColor = await projectRow.locator(".project-swatch").getAttribute("data-project-color");
  assert.match(projectColor, /^[0-3]$/);

  await page.getByRole("button", { name: "Calendar" }).click();
  await page.setViewportSize({ width: 900, height: 800 });
  await page.locator("#timer-description").fill("Browser check timer");
  await page.locator("#timer-project").selectOption({ label: "Browser check project" });
  const projectId = await page.locator("#timer-project").inputValue();
  await page.getByRole("button", { name: "Start timer" }).click();
  const stop = page.getByRole("button", { name: "Stop timer" });
  await stop.waitFor();
  const activeTimer = () => page.evaluate(async () => (await fetch("/api/timer")).json());
  const originalTimer = await activeTimer();
  const editTimer = page.getByRole("button", { name: "Edit running entry" });
  const liveEntry = page.locator(".calendar-segment.is-current .calendar-entry");
  const liveShares = page.getByRole("group", { name: "Share of tracked time" });
  await liveShares.getByText("100%", { exact: true }).waitFor();
  await page.locator("#timer-project").selectOption(String(destination.id));
  await liveEntry.getByText(destination.name, { exact: true }).waitFor({ state: "attached" });
  assert.deepEqual(await activeTimer(), { ...originalTimer, project_id: destination.id, project_name: destination.name });
  await page.reload();
  await liveEntry.getByText(destination.name, { exact: true }).waitFor({ state: "attached" });
  assert.equal(await page.locator("#timer-project").inputValue(), String(destination.id));
  await page.locator("#timer-project").selectOption("");
  await liveEntry.getByText("No project", { exact: true }).waitFor({ state: "attached" });
  await liveShares.locator(".project-share").filter({ hasText: "No project" }).getByText("100%").waitFor();
  assert.deepEqual(await activeTimer(), { ...originalTimer, project_id: null, project_name: null });
  await liveEntry.press("Enter");
  const runningEditor = page.getByRole("dialog", { name: "Edit entry" });
  const saveRunning = runningEditor.getByRole("button", { name: "Save entry" });
  await runningEditor.getByText("leave End blank to keep running").waitFor();
  await runningEditor.getByLabel("Description").fill("Browser check timer edited");
  await runningEditor.locator("#entry-project").selectOption(projectId);
  await runningEditor.getByLabel("Billable time").check();
  await saveRunning.click();
  await editTimer.getByText("Browser check timer edited").waitFor();
  await liveEntry.getByText("Browser check project", { exact: true }).waitFor({ state: "attached" });
  assert.deepEqual(await activeTimer(), { ...originalTimer, description: "Browser check timer edited", billable: true });

  const stopBounds = await stop.boundingBox();
  const timerBounds = await page.getByRole("region", { name: "Timer" }).boundingBox();
  assert.ok(stopBounds && timerBounds && stopBounds.x + stopBounds.width <= timerBounds.x + timerBounds.width);
  await stop.click();
  await page.getByRole("button", { name: "Resume last entry" }).click();
  await page.getByRole("button", { name: "Stop timer" }).waitFor();
  await editTimer.getByText("Browser check timer edited").waitFor();
  assert.equal(await page.locator("#timer-project").inputValue(), projectId);
  assert.equal((await activeTimer()).billable, true);
  await page.getByRole("button", { name: "Stop timer" }).click();
  await page.setViewportSize({ width: 1280, height: 800 });

  await page.getByRole("button", { name: "New entry" }).click();
  await page.getByLabel("Description", { exact: true }).fill("Browser check manual entry");
  await page.locator("#entry-project").selectOption({ label: "Browser check project" });
  const date = await page.evaluate(() => {
    const now = new Date();
    return `${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, "0")}-${String(now.getDate()).padStart(2, "0")}`;
  });
  await page.getByLabel("Start", { exact: true }).nth(0).fill(`${date}T10:00`);
  await page.getByLabel("End", { exact: true }).nth(0).fill(`${date}T10:45`);
  await page.getByRole("button", { name: "Save entry" }).click();
  const entryButton = page.getByRole("button", { name: /Browser check manual entry/ });
  await entryButton.waitFor();
  assert.equal(await entryButton.getAttribute("data-project-color"), projectColor);

  await page.getByRole("button", { name: /Browser check manual entry/ }).click();
  await page.getByLabel("Description", { exact: true }).fill("Edited browser check entry");
  await page.getByRole("button", { name: "Save entry" }).click();
  await page.getByRole("button", { name: /Edited browser check entry/ }).waitFor();

  await page.getByRole("button", { name: "New entry" }).click();
  await page.getByLabel("Description", { exact: true }).fill("Browser check planned block");
  await page.locator("#entry-project").selectOption({ label: "Browser check project" });
  await page.getByLabel("Start", { exact: true }).nth(0).fill("");
  await page.getByLabel("End", { exact: true }).nth(0).fill("");
  await page.getByLabel("Start", { exact: true }).nth(1).fill(`${date}T13:00`);
  await page.getByLabel("End", { exact: true }).nth(1).fill(`${date}T15:00`);
  await page.getByRole("button", { name: "Save entry" }).click();
  await page.getByRole("button", { name: /Planned: Browser check planned block/ }).waitFor();

  await page.getByRole("button", { name: "Reports" }).click();
  await page.locator("#report-start").fill(date);
  await page.locator("#report-end").fill(date);
  await page.getByRole("button", { name: "Update report" }).click();
  await page.waitForFunction(() => document.querySelector("#report-total").textContent === "00:45");
  const reportRow = page.locator("#report-rows tr").filter({ hasText: "Browser check project" });
  await reportRow.waitFor();
  assert.match(await reportRow.innerText(), /00:45/);

  await page.getByRole("button", { name: "New entry" }).click();
  await page.getByLabel("Description", { exact: true }).fill("Browser check daylight saving entry");
  await page.locator("#entry-project").selectOption({ label: "Browser check project" });
  await page.getByLabel("Start", { exact: true }).nth(0).fill("2026-03-08T01:30");
  await page.getByLabel("End", { exact: true }).nth(0).fill("2026-03-08T03:30");
  await page.getByRole("button", { name: "Save entry" }).click();

  await page.getByRole("button", { name: "Reports" }).click();
  await page.locator("#report-start").fill("2026-03-08");
  await page.locator("#report-end").fill("2026-03-08");
  await page.getByRole("button", { name: "Update report" }).click();
  await page.waitForFunction(() => document.querySelector("#report-total").textContent === "01:00");
  const daylightSavingRow = page.locator("#report-rows tr").filter({ hasText: "Browser check project" });
  await daylightSavingRow.waitFor();
  assert.match(await daylightSavingRow.innerText(), /01:00/);

  const importedEntry = await page.evaluate(async ({ date, projectId }) => {
    const started_at = new Date(`${date}T09:00:12`).getTime();
    const response = await fetch("/api/entries", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        description: "Imported precision entry",
        project_id: Number(projectId),
        task_id: null,
        started_at,
        ended_at: started_at + 60345,
        planned_start: null,
        planned_end: null,
        billable: false,
      }),
    });
    if (!response.ok) throw new Error(`Could not seed imported entry (${response.status})`);
    return response.json();
  }, { date, projectId });

  await page.getByRole("button", { name: "Projects" }).click();
  await projectRow.getByRole("button", { name: "Archive" }).click();
  await projectRow.getByRole("button", { name: "Restore" }).waitFor();

  await page.reload();
  await page.getByRole("heading", { name: "Calendar" }).waitFor();
  const precisionBlock = page.getByRole("button", { name: /Imported precision entry/ });
  assert.match(await precisionBlock.getAttribute("aria-label"), /9:00\s+AM to 9:01\s+AM/);
  await precisionBlock.click();
  await page.getByLabel("Description", { exact: true }).fill("Edited imported precision entry");
  await page.getByRole("button", { name: "Save entry" }).click();
  await page.getByRole("button", { name: /Edited imported precision entry/ }).waitFor();
  const preservedEntry = await page.evaluate(async ({ date, id }) => {
    const start = new Date(`${date}T00:00:00`).getTime();
    const end = new Date(start);
    end.setDate(end.getDate() + 1);
    const response = await fetch(`/api/entries?start=${start}&end=${end.getTime()}`);
    const entries = await response.json();
    return entries.find((entry) => entry.id === id);
  }, { date, id: importedEntry.id });
  assert.equal(preservedEntry.started_at, importedEntry.started_at);
  assert.equal(preservedEntry.ended_at, importedEntry.ended_at);
  assert.equal(preservedEntry.project_id, Number(projectId));
  assert.equal(preservedEntry.task_id, null);

  await page.getByRole("button", { name: /Edited browser check entry/ }).click();
  await page.getByLabel("Description", { exact: true }).fill("");
  await page.getByRole("button", { name: "Save entry" }).click();
  const untitledEntry = page.getByRole("button", { name: /^Tracked: 45m/ });
  await untitledEntry.waitFor();
  assert.equal(await untitledEntry.locator(".entry-title").innerText(), "45m");
  assert.match(await untitledEntry.getAttribute("title"), /45m.*10:00\s+AM to 10:45\s+AM/);
  await untitledEntry.click();
  assert.equal(await page.getByLabel("Description", { exact: true }).inputValue(), "");
  page.once("dialog", (dialog) => dialog.accept());
  await page.getByRole("button", { name: "Delete entry" }).click();
  await untitledEntry.waitFor({ state: "detached" });

  const peer = await context.newPage();
  await peer.addInitScript(() => {
    // Keep the five-second polling fallback from satisfying the cross-tab check.
    const setInterval = window.setInterval.bind(window);
    window.setInterval = (callback, delay, ...args) => setInterval(callback, delay === 5000 ? 60000 : delay, ...args);
  });
  await peer.goto(baseURL);
  await peer.getByRole("button", { name: "Reports" }).click();
  assert.equal(await peer.title(), "Chron");
  await page.locator("#timer-description").fill("Shared timer across tabs");
  await page.getByRole("button", { name: "Start timer" }).click();
  const hasRunningTitle = () => /^\d{2,}:\d{2}:\d{2} · Chron$/.test(document.title)
    && document.title === `${document.querySelector("#timer-elapsed").textContent} · Chron`;
  await Promise.all([page.waitForFunction(hasRunningTitle), peer.waitForFunction(hasRunningTitle, null, { timeout: 5000 })]);
  const firstTitle = await peer.title();
  await peer.waitForFunction((previous) => document.title !== previous, firstTitle, { timeout: 5000 });
  await peer.getByRole("button", { name: "Calendar" }).click();
  const peerStop = peer.getByRole("button", { name: "Stop timer" });
  await peerStop.waitFor();
  const peerEdit = peer.getByRole("button", { name: "Edit running entry" });
  await peerEdit.getByText("Shared timer across tabs").waitFor();
  await editTimer.click();
  await runningEditor.getByLabel("Description").fill("Stale edit");
  await peerStop.click();
  const hasIdleTitle = () => document.title === "Chron";
  await Promise.all([page.waitForFunction(hasIdleTitle), peer.waitForFunction(hasIdleTitle, null, { timeout: 5000 })]);
  await saveRunning.click();
  await runningEditor.getByText(/The running entry changed/).waitFor();
  assert.equal(await activeTimer(), null);
  await runningEditor.getByRole("button", { name: "Cancel" }).click();

  await page.locator("#timer-description").fill("");
  await page.getByRole("button", { name: "Start timer" }).click();
  await peer.waitForFunction(hasRunningTitle, null, { timeout: 5000 });
  await peerEdit.getByText("No description").waitFor();
  const blankTimer = await activeTimer();
  await editTimer.click();
  await runningEditor.locator("#entry-start").fill("");
  await saveRunning.click();
  await runningEditor.getByText("A running entry needs a start time.").waitFor();
  await runningEditor.locator("#entry-start").fill("2026-03-08T02:30");
  await saveRunning.click();
  await runningEditor.getByText("That local time does not exist because the clock changes.").waitFor();
  const yesterday = new Date(Date.parse(date) - 86400000).toISOString().slice(0, 10);
  const start = `${yesterday}T23:30`;
  await runningEditor.locator("#entry-start").fill(start);
  await runningEditor.getByLabel("Description").fill("Overnight work");
  await runningEditor.locator("#entry-planned-start").fill(`${date}T11:00`);
  await saveRunning.click();
  await runningEditor.getByText("Planned time needs both a start and an end.").waitFor();
  assert.deepEqual(await activeTimer(), blankTimer);
  await runningEditor.locator("#entry-planned-end").fill(`${date}T12:00`);
  await saveRunning.click();
  await peerEdit.getByText("Overnight work").waitFor();
  await peer.getByRole("button", { name: /Planned: Overnight work/ }).waitFor();
  assert.deepEqual(await activeTimer(), {
    ...blankTimer, description: "Overnight work",
    started_at: await page.evaluate((value) => Date.parse(value), start),
    planned_start: await page.evaluate((value) => Date.parse(value), `${date}T11:00`),
    planned_end: await page.evaluate((value) => Date.parse(value), `${date}T12:00`),
  });
  await liveEntry.click();
  assert.equal(await runningEditor.locator("#entry-start").inputValue(), start);
  page.once("dialog", (dialog) => dialog.accept());
  await page.getByRole("button", { name: "Delete entry" }).click();
  await peer.waitForFunction(hasIdleTitle, null, { timeout: 5000 });
  await peer.close();

  const multiline = await page.request.post(new URL("/api/timer", baseURL).href, {
    data: { description: "Design review\nFollow up on notes" },
  });
  assert.equal(multiline.status(), 201);
  await page.reload();
  await editTimer.click();
  await runningEditor.getByLabel("Billable time").check();
  await saveRunning.click();
  await runningEditor.waitFor({ state: "hidden" });
  assert.deepEqual(await activeTimer(), { ...await multiline.json(), billable: true });
  await stop.click();
  await stop.waitFor({ state: "hidden" });

  await checkCalendarCards();

  const entriesRoute = /\/api\/entries\?start=/;
  const oldEntries = Promise.withResolvers();
  const releaseEntries = Promise.withResolvers();
  let entryRequests = 0;
  await page.route(entriesRoute, async (route) => {
    const url = new URL(route.request().url());
    if (++entryRequests === 1) {
      oldEntries.resolve(url.href);
      await releaseEntries.promise;
      return route.fulfill({ json: [] });
    }
    return route.fulfill({ json: [{
      id: 7001,
      description: "",
      started_at: Number(url.searchParams.get("start")) + 9 * 3600000,
      ended_at: null,
    }] });
  });
  await page.locator("#previous-period").click();
  const oldEntriesUrl = await oldEntries.promise;
  await page.locator("#next-period").click();
  const historicalOpen = page.getByRole("button", { name: /started at .*end unavailable/ });
  await historicalOpen.waitFor();
  assert.equal(await historicalOpen.innerText(), "End unavailable");
  const lateEntries = page.waitForResponse(oldEntriesUrl);
  releaseEntries.resolve();
  await (await lateEntries).finished();
  await page.evaluate(() => new Promise(requestAnimationFrame));
  assert.equal(await historicalOpen.count(), 1);
  await page.unroute(entriesRoute);

  const reportDate = "2024-02-29";
  const reportFixture = await page.request.post(new URL("/api/entries", baseURL).href, {
    headers: { Origin: new URL(baseURL).origin },
    data: {
      description: "Report replacement fixture",
      started_at: Date.parse("2024-02-29T14:00:00Z"),
      ended_at: Date.parse("2024-02-29T14:01:00Z"),
    },
  });
  assert.equal(reportFixture.status(), 201);
  const reportRoute = /\/reports\/results\?/;
  const releaseReport = Promise.withResolvers();
  const lateReportHandled = Promise.withResolvers();
  let reportRequests = 0;
  await page.route(reportRoute, async (route) => {
    if (++reportRequests === 1) {
      await releaseReport.promise;
      try {
        await route.fulfill({ contentType: "text/html", body: '<strong id="report-total">99:59</strong>' });
      } catch (error) {
        if (!route.request().failure()) throw error;
      } finally {
        lateReportHandled.resolve();
      }
      return;
    }
    return route.continue();
  });
  const oldReport = page.waitForRequest((request) => reportRoute.test(request.url()));
  await page.getByRole("button", { name: "Reports" }).click();
  const oldRequest = await oldReport;
  assert.equal(oldRequest.method(), "GET");
  const abortedReport = page.waitForEvent("requestfailed", { predicate: (request) => request.url() === oldRequest.url() });
  const latestReport = page.waitForResponse((response) => reportRoute.test(response.url()) && response.url() !== oldRequest.url());
  try {
    await page.locator("#report-start").fill(reportDate);
    await page.locator("#report-end").fill(reportDate);
    await page.getByRole("button", { name: "Update report" }).click();
    assert.match((await abortedReport).failure().errorText, /ERR_ABORTED/);
    assert.match((await latestReport).headers()["content-type"], /^text\/html\b/);
    await page.waitForFunction(() => document.querySelector("#report-total")?.textContent === "00:01");
    await page.locator("#report-rows").getByText("No project", { exact: true }).waitFor();
    await page.locator("#report-range").getByText(/Feb 29, 2024/).waitFor();
  } finally {
    releaseReport.resolve();
  }
  await lateReportHandled.promise;
  assert.equal(await page.locator("#report-total").textContent(), "00:01");
  await page.unroute(reportRoute);

  await page.route(reportRoute, (route) => route.fulfill({ status: 400, json: { error: "Report date range rejected" } }));
  await page.getByRole("button", { name: "Update report" }).click();
  await page.getByText("Report date range rejected", { exact: true }).waitFor();
  assert.equal(await page.locator("#report-results").getAttribute("aria-busy"), "false");
  await page.unroute(reportRoute);

  for (const data of [
    { description: "Export overnight", started_at: "2024-02-19T23:30:00-05:00", ended_at: "2024-02-20T00:15:00-05:00" },
    { description: '=Export "café",\nline two', started_at: "2024-02-21T09:00:00-05:00", ended_at: "2024-02-21T10:00:05-05:00", billable: true },
    { description: "Export planned only", planned_start: "2024-02-21T12:00:00-05:00", planned_end: "2024-02-21T13:00:00-05:00" },
    { description: "Export outside range", started_at: "2024-02-22T00:00:00-05:00", ended_at: "2024-02-22T01:00:00-05:00" },
  ]) {
    for (const key of ["started_at", "ended_at", "planned_start", "planned_end"]) if (data[key]) data[key] = Date.parse(data[key]);
    const response = await page.request.post(new URL("/api/entries", baseURL).href, { headers: { Origin: new URL(baseURL).origin }, data });
    assert.equal(response.status(), 201);
  }
  const exportButton = page.getByRole("button", { name: "Export CSV" });
  await page.locator("#report-start").fill("2024-02-20");
  await page.locator("#report-end").fill("2024-02-21");
  const exportDownload = page.waitForEvent("download");
  await exportButton.click();
  const exported = await exportDownload;
  assert.equal(exported.suggestedFilename(), "chron-2024-02-20-to-2024-02-21.csv");
  assert.equal(await readFile(await exported.path(), "utf8"), [
    '\ufeff"Start","End","Duration","Description","Project","Task","Billable"',
    '"2024-02-20 00:00:00","2024-02-20 00:15:00","00:15:00","Export overnight","","","No"',
    `"2024-02-21 09:00:00","2024-02-21 10:00:05","01:00:05","'=Export ""café"",\nline two","","","Yes"`,
    "",
  ].join("\r\n"));
  await page.locator("#report-end").fill("2024-02-19");
  await exportButton.click();
  await page.getByText("Choose a valid date range", { exact: true }).waitFor();

  await page.getByRole("button", { name: "Projects" }).click();
  await page.getByRole("button", { name: "Add project" }).click();
  await page.getByLabel("Name", { exact: true }).fill("Workflow calendar project");
  await page.getByLabel("Color", { exact: true }).selectOption("plum");
  await page.getByRole("button", { name: "Save project" }).click();
  const workflowProject = page.locator(".project-row").filter({ hasText: "Workflow calendar project" });
  await workflowProject.locator('.project-swatch[data-project-color="3"]').waitFor();
  await workflowProject.getByRole("button", { name: "Edit", exact: true }).click();
  await page.getByLabel("Color", { exact: true }).selectOption("blue");
  await page.getByRole("button", { name: "Save project" }).click();
  await workflowProject.locator('.project-swatch[data-project-color="1"]').waitFor();

  await page.getByRole("button", { name: "Calendar" }).click();
  const workweek = page.getByRole("button", { name: "Workweek", exact: true });
  await workweek.click();
  await page.waitForFunction(() => document.querySelectorAll(".day-column").length === 5);
  const mondayColumn = page.locator(".day-column").first();
  const monday = await mondayColumn.getAttribute("data-date");
  await page.reload();
  await page.waitForFunction(() => document.querySelectorAll(".day-column").length === 5);
  assert.equal(await workweek.getAttribute("aria-pressed"), "true");
  assert.equal(await mondayColumn.getAttribute("data-date"), monday);
  const filter = page.getByRole("combobox", { name: "Project filter" });
  await filter.selectOption({ label: "Workflow calendar project" });
  const workflowProjectId = Number(await filter.inputValue());

  await page.evaluate(async ({ date, project }) => {
    async function post(path, input) {
      const response = await fetch(path, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(input),
      });
      if (!response.ok) throw new Error(`Could not seed ${path} (${response.status})`);
      return response.json();
    }
    const other = await post("/api/projects", { name: "Workflow other project" });
    const at = (time) => new Date(`${date}T${time}`).getTime();
    await post("/api/entries", { description: "Workflow across midnight", project_id: project,
      started_at: at("23:30"), ended_at: at("23:30") + 45 * 60000 });
    const laterDay = new Date(at("10:00"));
    laterDay.setDate(laterDay.getDate() + 2);
    await post("/api/entries", { description: "Workflow carry remainder", project_id: project,
      started_at: laterDay.getTime(), ended_at: laterDay.getTime() + 5 * 60000 });
    await post("/api/entries", { description: "Workflow planned only", project_id: project,
      planned_start: at("11:00"), planned_end: at("12:00") });
    await post("/api/entries", { description: "Workflow other tracked", project_id: other.id,
      started_at: at("08:00"), ended_at: at("08:30") });
  }, { date: monday, project: workflowProjectId });

  await page.reload();
  const otherTracked = page.getByRole("button", { name: /Workflow other tracked/ });
  await otherTracked.waitFor();
  const expectCalendarPomodoros = (text) =>
    page.waitForFunction((expected) => document.querySelector("#calendar-pomodoros").textContent === expected, text);
  await filter.selectOption({ label: "Workflow other project" });
  await expectCalendarPomodoros("1 Pomodoro · 25 min each");
  await filter.selectOption({ label: "Workflow calendar project" });
  await otherTracked.waitFor({ state: "detached" });
  await expectCalendarPomodoros("2 Pomodoros · 25 min each");
  await page.getByRole("button", { name: "Next period" }).click();
  await expectCalendarPomodoros("0 Pomodoros · 25 min each");
  await page.getByRole("button", { name: "Previous period" }).click();
  await expectCalendarPomodoros("2 Pomodoros · 25 min each");
  const calendarPomodoroButton = page.getByRole("button", { name: "Pomodoros", exact: true });
  const dailyPomodoroDialog = page.getByRole("dialog", { name: "Daily Pomodoros" });
  await calendarPomodoroButton.click();
  await dailyPomodoroDialog.getByText(/Workflow calendar project/).waitFor();
  const calendarPomodoroTable = dailyPomodoroDialog.getByRole("table", { name: "Daily Pomodoro report" });
  await calendarPomodoroTable.locator(`time[datetime="${monday}"]`).waitFor();
  assert.deepEqual(await calendarPomodoroTable.locator("tbody tr").evaluateAll((rows) =>
    rows.slice(0, 3).map((row) => [...row.cells].slice(1).map((cell) => cell.textContent.trim()))), [
    ["00:30:00", "1", "00:05:00"],
    ["00:15:00", "0", "00:20:00"],
    ["00:05:00", "1", "00:00:00"],
  ]);
  assert.match(await calendarPomodoroTable.locator("tfoot").innerText(), /00:50:00\s+2\s+00:00:00/);
  await page.keyboard.press("Escape");
  await dailyPomodoroDialog.waitFor({ state: "hidden" });
  assert.equal(await calendarPomodoroButton.evaluate((button) => button === document.activeElement), true);

  const releaseCalendarReport = Promise.withResolvers();
  const calendarReportHandled = Promise.withResolvers();
  await page.route(reportRoute, async (route) => {
    await releaseCalendarReport.promise;
    try {
      await route.continue();
    } catch (error) {
      if (!route.request().failure()) throw error;
    } finally {
      calendarReportHandled.resolve();
    }
  }, { times: 1 });
  const calendarReport = page.waitForRequest((request) => reportRoute.test(request.url()));
  await calendarPomodoroButton.click();
  const pendingCalendarReport = await calendarReport;
  const abortedCalendarReport = page.waitForEvent("requestfailed", (request) => request === pendingCalendarReport);
  try {
    await dailyPomodoroDialog.getByRole("button", { name: "Close", exact: true }).click();
    assert.match((await abortedCalendarReport).failure().errorText, /ERR_ABORTED/);
  } finally {
    releaseCalendarReport.resolve();
  }
  await calendarReportHandled.promise;

  await page.route(/\/reports\/results\?/, (route) => route.fulfill({ status: 500, body: "Test report failure" }), { times: 1 });
  await calendarPomodoroButton.click();
  await dailyPomodoroDialog.getByText("Could not load daily Pomodoros.").waitFor();
  assert.equal(await calendarPomodoroTable.count(), 0);
  await dailyPomodoroDialog.getByRole("button", { name: "Close", exact: true }).click();
  await page.waitForFunction(() => {
    const totals = [...document.querySelectorAll(".day-total")].map((node) => node.textContent.trim());
    return totals[0] === "00:30" && totals[1] === "00:15";
  });
  const tracked = page.getByRole("button", { name: /Workflow across midnight/ }).first();
  assert.equal(await tracked.getAttribute("data-project-color"), "1");

  await calendarScroll.evaluate((node) => {
    node.scrollIntoView({ block: "start" });
    node.scrollTop = node.querySelector(".day-column").offsetHeight * (8 / 24);
  });
  const clickPoint = await calendarPoint(mondayColumn, 9 * 60 + 20);
  await page.mouse.click(clickPoint.x, clickPoint.y);
  const newEntry = page.getByRole("dialog", { name: "New entry" });
  await newEntry.waitFor();
  assert.equal(await newEntry.locator("#entry-start").inputValue(), `${monday}T09:15`);
  assert.equal(await newEntry.locator("#entry-end").inputValue(), `${monday}T10:15`);
  assert.equal(await newEntry.locator("#entry-project").inputValue(), String(workflowProjectId));
  await newEntry.getByRole("button", { name: "Cancel", exact: true }).click();

  const later = await calendarPoint(mondayColumn, 13 * 60 + 4);
  const earlier = await calendarPoint(mondayColumn, 12 * 60 + 4);
  await page.mouse.move(later.x, later.y);
  await page.mouse.down();
  await page.mouse.move(earlier.x, earlier.y, { steps: 5 });
  await page.locator(".calendar-selection").waitFor();
  await page.mouse.up();
  await newEntry.waitFor();
  assert.equal(await newEntry.locator("#entry-start").inputValue(), `${monday}T12:00`);
  assert.equal(await newEntry.locator("#entry-end").inputValue(), `${monday}T13:15`);
  await newEntry.getByLabel("Description", { exact: true }).fill("Workflow dragged entry");
  await newEntry.getByRole("button", { name: "Save entry" }).click();
  await page.getByRole("button", { name: /Workflow dragged entry/ }).waitFor();
  await page.waitForFunction(() => document.querySelector(".day-total").textContent.trim() === "01:45");
  await expectCalendarPomodoros("5 Pomodoros · 25 min each");
  await mondayColumn.press("ArrowDown");
  await mondayColumn.press("Enter");
  assert.equal(await newEntry.locator("#entry-start").inputValue(), `${monday}T09:15`);
  await newEntry.getByRole("button", { name: "Cancel", exact: true }).click();
  await page.getByRole("button", { name: "Reports" }).click();
  await page.locator("#report-start").fill(monday);
  await page.locator("#report-end").fill(monday);
  await page.getByRole("button", { name: "Update report" }).click();
  const filteredReport = page.locator("#report-rows tr").filter({ hasText: "Workflow calendar project" });
  await filteredReport.filter({ hasText: "01:45" }).waitFor();
  assert.match(await filteredReport.innerText(), /01:45/);

  const addPomodoroEntry = (description, project, start, end) => page.request.post(
    new URL("/api/entries", baseURL).href,
    {
      headers: { Origin: new URL(baseURL).origin },
      data: {
        description,
        project_id: project,
        started_at: Date.parse(start),
        ended_at: Date.parse(end),
      },
    },
  );
  const pomodoroEntries = await Promise.all([
    addPomodoroEntry("Pomodoro focus day one", Number(projectId), "2024-03-01T09:00:00-05:00", "2024-03-01T09:24:00-05:00"),
    addPomodoroEntry("Pomodoro focus day two", Number(projectId), "2024-03-02T09:00:00-05:00", "2024-03-02T09:02:00-05:00"),
    addPomodoroEntry("Pomodoro filtered out", null, "2024-03-01T09:00:00-05:00", "2024-03-01T10:00:00-05:00"),
  ]);
  assert.deepEqual(pomodoroEntries.map((response) => response.status()), [201, 201, 201]);

  const sharesPage = await browser.newPage({ timezoneId: "America/New_York", locale: "en-US", viewport: { width: 390, height: 800 } });
  sharesPage.setDefaultTimeout(5000);
  await sharesPage.clock.install({ time: new Date("2024-03-01T11:59:00-05:00") });
  await sharesPage.clock.pauseAt(new Date("2024-03-01T12:00:00-05:00"));
  await sharesPage.goto(baseURL);
  const shares = sharesPage.getByRole("group", { name: "Share of tracked time" });
  const projectShare = (name, percent) => shares.locator(".project-share").filter({ hasText: name }).getByText(percent, { exact: true });
  // The week includes one unassigned minute on Thursday and two project minutes on Saturday.
  await projectShare("Browser check project", "30%").waitFor();
  await sharesPage.getByRole("button", { name: "Workweek", exact: true }).click();
  await projectShare("Browser check project", "28%").waitFor();
  await sharesPage.getByRole("button", { name: "Day", exact: true }).click();
  await projectShare("Browser check project", "29%").waitFor();
  await projectShare("No project", "71%").waitFor();
  assert.ok(await sharesPage.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  const shareFilter = sharesPage.getByRole("combobox", { name: "Project filter" });
  await shareFilter.selectOption(projectId);
  await projectShare("Browser check project", "29%").waitFor();
  assert.equal(await shares.locator(".project-share").count(), 1);
  await sharesPage.getByRole("button", { name: "Previous period" }).click();
  await projectShare("Browser check project", "0%").waitFor();
  await sharesPage.getByRole("button", { name: "Previous period" }).click();
  await shares.getByText("No tracked time in this period").waitFor();
  await sharesPage.route(/\/api\/report\?/, (route) => route.fulfill({ status: 500, body: "Test report failure" }), { times: 1 });
  await sharesPage.getByRole("button", { name: "Next period" }).click();
  await shares.getByText("Project shares unavailable").waitFor();
  await sharesPage.getByRole("button", { name: "Next period" }).click();
  await projectShare("Browser check project", "29%").waitFor();

  const runningStart = Date.parse("2024-03-01T11:36:00-05:00");
  await sharesPage.route("**/api/timer", (route) => route.fulfill({ json: {
    id: 7002, project_id: workflowProjectId, description: "Live shares", started_at: runningStart, ended_at: null,
  } }));
  await sharesPage.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  const dayTotal = sharesPage.locator(".day-heading.is-today .day-total");
  await projectShare("Browser check project", "22%").waitFor();
  await dayTotal.getByText("00:24", { exact: true }).waitFor();
  await shareFilter.selectOption("");
  await projectShare("Workflow calendar project", "22%").waitFor();
  await dayTotal.getByText("01:48:00", { exact: true }).waitFor();
  await sharesPage.clock.fastForward(37 * 60000);
  await projectShare("Workflow calendar project", "42%").waitFor();
  await projectShare("Browser check project", "17%").waitFor();
  assert.match(await shares.locator(".project-share").first().innerText(), /Workflow calendar project/);
  await dayTotal.getByText("02:25:00", { exact: true }).waitFor();
  await sharesPage.clock.fastForward(1000);
  await dayTotal.getByText("02:25:01", { exact: true }).waitFor();
  await sharesPage.clock.setSystemTime(new Date("2024-03-02T00:03:00-05:00"));
  await sharesPage.getByRole("button", { name: "Today", exact: true }).click();
  await projectShare("Workflow calendar project", "60%").waitFor();
  await dayTotal.getByText("00:05:00", { exact: true }).waitFor();
  await sharesPage.close();

  await page.locator("#report-start").fill("2024-03-01");
  await page.locator("#report-end").fill("2024-03-02");
  await page.locator("#report-type").selectOption("pomodoros");
  assert.equal(await exportButton.isVisible(), false);
  await page.locator("#pomodoro-project").selectOption(projectId);
  assert.equal(await page.locator("#pomodoro-session-minutes").inputValue(), "25");
  await page.getByRole("button", { name: "Update report" }).click();
  const pomodoroTable = page.getByRole("table", { name: "Daily Pomodoro report" });
  await page.waitForFunction(() => document.querySelector("#pomodoro-count")?.textContent.trim() === "1");
  assert.deepEqual(
    await pomodoroTable.locator("time").evaluateAll((days) => days.map((day) => day.dateTime)),
    ["2024-03-01", "2024-03-02"],
  );
  const pomodoroRows = async () => pomodoroTable.locator("tbody tr").evaluateAll((rows) => rows
    .map((row) => [...row.cells].slice(1).map((cell) => cell.textContent.trim())));
  assert.deepEqual(await pomodoroRows(), [
    ["00:24:00", "0", "00:24:00"],
    ["00:02:00", "1", "00:01:00"],
  ]);
  assert.deepEqual(
    await pomodoroTable.locator("tfoot tr").evaluate((row) => [...row.cells].map((cell) => cell.textContent.trim())),
    ["Total", "00:26:00", "1", "00:01:00"],
  );
  await page.locator("#pomodoro-daily-reset").check();
  await page.getByRole("button", { name: "Update report" }).click();
  await page.waitForFunction(() => document.querySelector("#pomodoro-count")?.textContent.trim() === "0");
  assert.deepEqual(await pomodoroRows(), [
    ["00:24:00", "0", "00:24:00"],
    ["00:02:00", "0", "00:02:00"],
  ]);
  assert.deepEqual(
    await pomodoroTable.locator("tfoot tr").evaluate((row) => [...row.cells].map((cell) => cell.textContent.trim())),
    ["Total", "00:26:00", "0", "00:02:00"],
  );
  await page.locator("#pomodoro-session-minutes").fill("10");
  await page.getByRole("button", { name: "Update report" }).click();
  await page.waitForFunction(() => document.querySelector("#pomodoro-count")?.textContent.trim() === "2");
  await page.setViewportSize({ width: 390, height: 800 });
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  await page.locator("#report-type").selectOption("projects");
  await page.waitForFunction(() => document.querySelector("#report-total")?.textContent === "01:26");

  await page.setViewportSize({ width: 1280, height: 800 });
  const sourceHex = "#e74c3c";
  const paletteByTheme = {
    light: "rgb(84, 128, 167)",
    dark: "rgb(137, 185, 225)",
  };
  await page.route(/\/api\/projects$/, async (route) => {
    const response = await route.fetch();
    const projects = await response.json();
    return route.fulfill({
      response,
      json: projects.map((project) => {
        if (project.id === Number(projectId)) return { ...project, color: null, source_color: sourceHex };
        if (project.id === workflowProjectId) return { ...project, source_color: sourceHex };
        return project;
      }),
    });
  });
  await page.getByRole("button", { name: "Projects" }).click();
  const sourceRow = page.locator(".project-row").filter({ hasText: "Browser check project" });
  const sourceSwatch = sourceRow.locator('.project-swatch[data-project-color="source"]');
  await sourceSwatch.waitFor();
  const overrideRow = page.locator(".project-row").filter({ hasText: "Workflow calendar project" });
  const overrideSwatch = overrideRow.locator('.project-swatch[data-project-color="1"]');
  await overrideSwatch.waitFor();
  for (const [theme, paletteColor] of Object.entries(paletteByTheme)) {
    await page.locator("#theme-preference").selectOption(theme);
    assert.equal(await sourceSwatch.evaluate((node) => getComputedStyle(node).backgroundColor), "rgb(231, 76, 60)");
    assert.equal(await overrideSwatch.evaluate((node) => getComputedStyle(node).backgroundColor), paletteColor);
  }
  await page.getByRole("button", { name: "Calendar" }).click();
  await page.getByRole("button", { name: "Week", exact: true }).click();
  await page.waitForFunction(() => document.querySelectorAll(".day-column").length === 7);
  await page.locator("#calendar-project-filter").selectOption("");
  const sourceTracked = page.locator('.calendar-entry[aria-label*="Browser check timer"]').first();
  const sourcePlanned = page.locator('.calendar-entry[aria-label*="Browser check planned block"]');
  const overrideTracked = page.locator('.calendar-entry[aria-label*="Workflow across midnight"]').first();
  const overridePlanned = page.locator('.calendar-entry[aria-label*="Workflow planned only"]');
  await Promise.all([sourceTracked.waitFor(), sourcePlanned.waitFor(), overrideTracked.waitFor(), overridePlanned.waitFor()]);
  for (const [theme, paletteColor] of Object.entries(paletteByTheme)) {
    await page.locator("#theme-preference").selectOption(theme);
    assert.equal(await sourceTracked.evaluate((node) => getComputedStyle(node).borderLeftColor), "rgb(231, 76, 60)");
    const sourcePlannedStyle = await sourcePlanned.evaluate((node) => {
      const style = getComputedStyle(node);
      return { color: style.borderTopColor, line: style.borderTopStyle };
    });
    assert.deepEqual(sourcePlannedStyle, { color: "rgb(231, 76, 60)", line: "dashed" });
    assert.equal(await overrideTracked.getAttribute("data-project-color"), "1");
    assert.equal(await overrideTracked.evaluate((node) => getComputedStyle(node).borderLeftColor), paletteColor);
    const overridePlannedStyle = await overridePlanned.evaluate((node) => {
      const style = getComputedStyle(node);
      return { color: style.borderTopColor, line: style.borderTopStyle };
    });
    assert.deepEqual(overridePlannedStyle, { color: paletteColor, line: "dashed" });
  }
  await page.unroute(/\/api\/projects$/);
  await page.locator("#theme-preference").selectOption("system");

  const midnightDstContext = await browser.newContext({ timezoneId: "America/Santiago", locale: "en-US" });
  const midnightPage = await midnightDstContext.newPage();
  midnightPage.setDefaultTimeout(5000);
  await midnightPage.clock.setFixedTime(new Date("2026-09-06T12:00:00-03:00"));
  await midnightPage.goto(baseURL);
  const afterMidnightJump = await midnightPage.request.post(new URL("/api/entries", baseURL).href, {
    headers: { Origin: new URL(baseURL).origin },
    data: {
      description: "Following day after midnight clock jump",
      started_at: Date.parse("2026-09-07T00:15:00-03:00"),
      ended_at: Date.parse("2026-09-07T00:45:00-03:00"),
    },
  });
  assert.equal(afterMidnightJump.status(), 201);
  await midnightPage.getByRole("button", { name: "Day", exact: true }).click();
  const dstColumn = midnightPage.locator('.day-column[data-date="2026-09-06"]');
  await midnightPage.waitForFunction(() => document.querySelectorAll(".day-column").length === 1
    && document.querySelector(".day-total")?.textContent === "00:00");
  await dstColumn.press("Home");
  await dstColumn.press("Enter");
  await midnightPage.getByText("That local time does not exist because the clock changes.").waitFor();
  await midnightPage.reload();
  await dstColumn.press("Enter");
  const dstEntry = midnightPage.getByRole("dialog", { name: "New entry" });
  assert.equal(await dstEntry.locator("#entry-start").inputValue(), "2026-09-06T09:00");
  assert.equal(await dstEntry.locator("#entry-end").inputValue(), "2026-09-06T10:00");
  await dstEntry.getByRole("button", { name: "Cancel", exact: true }).click();
  await midnightPage.waitForFunction(() => document.querySelector(".day-total")?.textContent === "00:00");
  await midnightPage.getByRole("button", { name: "Pomodoros", exact: true }).click();
  const midnightDialog = midnightPage.getByRole("dialog", { name: "Daily Pomodoros" });
  await midnightDialog.locator('time[datetime="2026-09-06"]').waitFor();
  assert.deepEqual(await midnightDialog.locator("tbody td").allTextContents(), ["00:00:00", "0", "00:00:00"]);
  await midnightDialog.getByRole("button", { name: "Close", exact: true }).click();
  await midnightPage.getByRole("button", { name: "Reports" }).click();
  await midnightPage.locator("#report-start").fill("2026-09-06");
  await midnightPage.locator("#report-end").fill("2026-09-06");
  await midnightPage.getByRole("button", { name: "Update report" }).click();
  await midnightPage.waitForFunction(() => {
    const range = document.querySelector("#report-range");
    return Number(range?.dataset.start) === Date.parse("2026-09-06T01:00:00-03:00")
      && Number(range?.dataset.end) === Date.parse("2026-09-07T00:00:00-03:00")
      && document.querySelector("#report-total")?.textContent === "00:00";
  });
  await midnightPage.locator("#report-end").fill("2026-09-07");
  await midnightPage.locator("#report-type").selectOption("pomodoros");
  await midnightPage.waitForFunction(() => document.querySelector("#pomodoro-count")?.textContent.trim() === "1");
  const midnightFocus = midnightPage.getByRole("table", { name: "Daily Pomodoro report" });
  assert.deepEqual(await midnightFocus.locator("tbody tr td:first-of-type").allTextContents(), [
    "00:00:00",
    "00:30:00",
  ]);
  await midnightDstContext.close();

  const initialTelegramSettings = await page.request.get(new URL("/api/telegram", baseURL).href);
  assert.equal(initialTelegramSettings.status(), 200);
  const initialTelegramData = await initialTelegramSettings.json();
  assert.equal(initialTelegramData.chat, null);
  assert.equal(Object.hasOwn(initialTelegramData, "token"), false);
  let recoveryKeyRequests = 0;
  page.on("request", (request) => {
    if (new URL(request.url()).pathname === "/api/database/recovery-key") recoveryKeyRequests += 1;
  });
  await page.getByRole("button", { name: "Settings" }).click();
  await page.getByRole("heading", { name: "Settings" }).waitFor();
  await page.getByText("No Telegram bot is connected.").waitFor();
  assert.equal(recoveryKeyRequests, 0, "opening Settings must not request the recovery key");
  assert.equal(await page.locator("#telegram-weekday").inputValue(), "6");
  assert.equal(await page.locator("#telegram-time").inputValue(), "09:00");
  assert.equal(await page.locator("#telegram-timezone").inputValue(), "America/New_York");
  await page.getByRole("button", { name: "Show recovery key" }).click();
  const recoveryDialog = page.getByRole("dialog", { name: "Database recovery key" });
  await recoveryDialog.waitFor();
  const recoveryKeyError = page.locator("#recovery-key-error");
  await recoveryKeyError.waitFor();
  assert.equal(await recoveryKeyError.textContent(), "This database is not encrypted.");
  assert.equal(recoveryKeyRequests, 1);
  await recoveryDialog.getByRole("button", { name: "Close", exact: true }).click();
  await recoveryDialog.waitFor({ state: "hidden" });

  const recoveryKey = Array(4).fill("01234567-89abcdef").join("-");
  let recoveryKeyCall = 0;
  let startDelayedKeyResponse;
  const delayedKeyRequest = new Promise((resolve) => { startDelayedKeyResponse = resolve; });
  let releaseDelayedKeyResponse;
  const delayedKeyResponse = new Promise((resolve) => { releaseDelayedKeyResponse = resolve; });
  await page.route("**/api/database/recovery-key", async (route) => {
    recoveryKeyCall += 1;
    if (recoveryKeyCall === 1) return route.fulfill({ json: recoveryKey });
    startDelayedKeyResponse();
    await delayedKeyResponse;
    try {
      await route.fulfill({ json: recoveryKey });
    } catch { /* closing the dialog cancels the pending request */ }
  });
  await page.evaluate(() => {
    window.__printCalls = 0;
    window.print = () => { window.__printCalls += 1; };
  });
  await page.locator("#theme-preference").selectOption("dark");
  await page.getByRole("button", { name: "Show recovery key" }).click();
  await recoveryDialog.waitFor();
  await page.getByText(recoveryKey, { exact: true }).waitFor();
  assert.equal(recoveryKeyRequests, 2);
  await page.emulateMedia({ media: "print" });
  assert.equal(await page.locator("#recovery-key-dialog").evaluate((element) => getComputedStyle(element).display), "none", "ordinary printing must hide the recovery key");
  await page.emulateMedia({ media: "screen" });
  await recoveryDialog.getByRole("button", { name: "Print" }).click();
  await page.emulateMedia({ media: "print" });
  assert.equal(await page.locator(".app-shell").evaluate((element) => getComputedStyle(element).display), "none");
  assert.equal(await recoveryDialog.evaluate((element) => getComputedStyle(element).display), "block");
  assert.equal(await recoveryDialog.getByRole("heading").evaluate((element) => getComputedStyle(element).color), "rgb(0, 0, 0)");
  assert.equal(await page.locator("#recovery-key-value").evaluate((element) => getComputedStyle(element).userSelect), "all");
  await page.emulateMedia({ media: "screen" });
  assert.equal(await page.evaluate(() => window.__printCalls), 1);
  await page.evaluate(() => window.dispatchEvent(new Event("afterprint")));
  await recoveryDialog.waitFor({ state: "hidden" });
  assert.equal(await page.locator("#recovery-key-value").textContent(), "");

  await page.getByRole("button", { name: "Show recovery key" }).click();
  await recoveryDialog.waitFor();
  await delayedKeyRequest;
  const canceledKeyRequest = page.waitForEvent("requestfailed", (request) => new URL(request.url()).pathname === "/api/database/recovery-key");
  await recoveryDialog.getByRole("button", { name: "Close", exact: true }).click();
  releaseDelayedKeyResponse();
  await canceledKeyRequest;
  assert.equal(await recoveryDialog.isVisible(), false);
  assert.equal(await page.locator("#recovery-key-value").textContent(), "");
  await page.unroute("**/api/database/recovery-key");

  let telegramMock = { ...initialTelegramData, timezone: null };
  await page.route(/\/api\/telegram(?:$|\?)/, async (route) => {
    const method = route.request().method();
    if (method === "GET") return route.fulfill({ json: telegramMock });
    if (method === "PUT") {
      telegramMock = { ...telegramMock, ...route.request().postDataJSON(), next: "Saturday recap for Jan 4–8", last: "Sent last week" };
      return route.fulfill({ json: {} });
    }
    if (method === "DELETE") {
      telegramMock = { ...telegramMock, enabled: false, timezone: null, chat: null, next: null, last: null };
      return route.fulfill({ json: {} });
    }
    throw new Error(`Unexpected Telegram settings method ${method}`);
  });
  let chatChecks = 0;
  let pairAttempts = 0;
  await page.route("**/api/telegram/pair", (route) => {
    assert.equal(route.request().postDataJSON().token, "test-token-that-must-not-be-retained");
    pairAttempts += 1;
    return route.fulfill({ json: { url: `https://t.me/chron_test_bot?start=pair-code-${pairAttempts}`, pair_id: `pair-${pairAttempts}` } });
  });
  await page.route("**/api/telegram/pair/check", (route) => {
    assert.deepEqual(route.request().postDataJSON(), { pair_id: `pair-${pairAttempts}` });
    chatChecks += 1;
    return route.fulfill({ json: { chat: chatChecks === 1 ? null : "Chron user (private chat 42)" } });
  });
  await page.route("**/api/telegram/pair/confirm", (route) => {
    assert.deepEqual(route.request().postDataJSON(), { pair_id: `pair-${pairAttempts}` });
    telegramMock = { ...telegramMock, chat: "Chron user (private chat 42)" };
    return route.fulfill({ json: {} });
  });
  await page.getByLabel("Bot token").fill("test-token-that-must-not-be-retained");
  await page.getByRole("button", { name: "Connect bot" }).click();
  const openBot = page.getByRole("link", { name: "Open my bot in Telegram" });
  await openBot.waitFor();
  assert.equal(await openBot.getAttribute("href"), "https://t.me/chron_test_bot?start=pair-code-1");
  assert.equal(await page.getByLabel("Bot token").inputValue(), "");
  const pairStatus = page.locator("#telegram-pair-status");
  await page.getByRole("button", { name: "Check for chat" }).click();
  await pairStatus.getByText("No private chat found yet.", { exact: false }).waitFor();
  await page.getByRole("button", { name: "Start over" }).click();
  await page.getByLabel("Bot token").fill("test-token-that-must-not-be-retained");
  await page.getByRole("button", { name: "Connect bot" }).click();
  assert.equal(await openBot.getAttribute("href"), "https://t.me/chron_test_bot?start=pair-code-2");
  await page.getByRole("button", { name: "Check for chat" }).click();
  await pairStatus.getByText(/Found private chat/).waitFor();
  await page.getByRole("button", { name: "Confirm this chat" }).click();
  await page.getByText("Connected to Chron user (private chat 42)").waitFor();
  const telegramSettingsForm = page.locator("#telegram-settings-form");
  await telegramSettingsForm.getByLabel("Send weekly recaps").check();
  await page.locator("#telegram-weekday").selectOption("6");
  await page.locator("#telegram-time").fill("09:00");
  await page.locator("#telegram-timezone").fill("Europe/Paris");
  await telegramSettingsForm.getByRole("button", { name: "Save settings" }).click();
  await page.getByText("Next recap: Saturday recap for Jan 4–8").waitFor();
  await page.getByText("Last delivery: Sent last week").waitFor();
  assert.equal(telegramMock.enabled, true);
  assert.equal(telegramMock.timezone, "Europe/Paris");
  await page.getByRole("button", { name: "Disconnect bot" }).click();
  await page.getByText("No Telegram bot is connected.").waitFor();
  assert.equal(telegramMock.chat, null);
  await page.unroute(/\/api\/telegram(?:$|\?)/);
  await page.unroute("**/api/telegram/pair");
  await page.unroute("**/api/telegram/pair/check");
  await page.unroute("**/api/telegram/pair/confirm");

  console.log("Playwright flow passed: favicon, live timer edits and tab sync, themes, responsive layout, entry CRUD, planned/DST/precision cases, stale responses, remembered Workweek, calendar click and reverse drag, filtered daily totals, CSV export, saved project colors, Pomodoro reports, and Telegram settings and pairing.");
} finally {
  await browser.close();
}

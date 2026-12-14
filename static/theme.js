(() => {
  const key = "chron.theme";
  const root = document.documentElement;

  function applyTheme(preference) {
    if (preference === "light" || preference === "dark") {
      root.dataset.theme = preference;
    } else {
      delete root.dataset.theme;
    }
  }

  try {
    applyTheme(localStorage.getItem(key));
  } catch {
    // The browser's system preference still works when storage is disabled.
  }

  document.addEventListener("DOMContentLoaded", () => {
    const control = document.querySelector("#theme-preference");
    control.value = root.dataset.theme || "system";
    control.addEventListener("change", () => {
      applyTheme(control.value);
      try {
        if (control.value === "system") localStorage.removeItem(key);
        else localStorage.setItem(key, control.value);
      } catch {
        // The current page can still change its appearance.
      }
    });
  });
})();

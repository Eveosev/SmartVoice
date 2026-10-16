export type ThemeChoice = "system" | "light" | "dark";

export const THEME_KEY = "smartvoice.theme";

export function isTheme(value: unknown): value is ThemeChoice {
  return value === "system" || value === "light" || value === "dark";
}

export function readStoredTheme(): ThemeChoice {
  try {
    const value = localStorage.getItem(THEME_KEY);
    return isTheme(value) ? value : "system";
  } catch {
    return "system";
  }
}

export function themeLockedByQuery(): ThemeChoice | null {
  try {
    const value = new URLSearchParams(location.search).get("theme");
    return isTheme(value) ? value : null;
  } catch {
    return null;
  }
}

export function applyTheme(choice: ThemeChoice) {
  const root = document.documentElement;
  if (choice === "system") root.removeAttribute("data-theme");
  else root.dataset.theme = choice;
  const dark =
    choice === "dark" ||
    (choice === "system" && window.matchMedia("(prefers-color-scheme: dark)").matches);
  root.style.colorScheme = dark ? "dark" : "light";
}

export function persistTheme(choice: ThemeChoice) {
  try {
    localStorage.setItem(THEME_KEY, choice);
  } catch {
    /* private mode */
  }
  applyTheme(choice);
}

export function bootTheme(): ThemeChoice {
  const choice = themeLockedByQuery() ?? readStoredTheme();
  applyTheme(choice);
  return choice;
}

export function watchSystemTheme(onChange: () => void): () => void {
  const media = window.matchMedia("(prefers-color-scheme: dark)");
  const handler = () => onChange();
  media.addEventListener("change", handler);
  return () => media.removeEventListener("change", handler);
}

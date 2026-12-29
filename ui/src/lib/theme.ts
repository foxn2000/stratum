import { useEffect, useLayoutEffect, useState } from "react";
import { isTauri } from "../api";

export type ThemeChoice = "light" | "dark" | "system";
export const THEMES: ThemeChoice[] = ["light", "dark", "system"];

const KEY = "stratum.theme";
const system = matchMedia("(prefers-color-scheme: dark)");

/** Applies the chosen theme to the page and, in the desktop app, to the window frame. */
export function useTheme(): [ThemeChoice, (choice: ThemeChoice) => void] {
  const [choice, setChoice] = useState(readChoice);
  const [systemDark, setSystemDark] = useState(system.matches);
  useEffect(() => {
    const onChange = () => setSystemDark(system.matches);
    system.addEventListener("change", onChange);
    return () => system.removeEventListener("change", onChange);
  }, []);
  const dark = choice === "system" ? systemDark : choice === "dark";
  useLayoutEffect(() => {
    document.documentElement.dataset.theme = dark ? "dark" : "light";
  }, [dark]);
  useEffect(() => {
    void syncWindow(choice);
  }, [choice]);
  const choose = (next: ThemeChoice) => {
    setChoice(next);
    try {
      localStorage.setItem(KEY, next);
    } catch {
      // The choice still applies until the window closes.
    }
  };
  return [choice, choose];
}

async function syncWindow(choice: ThemeChoice) {
  if (!isTauri()) return;
  try {
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    await getCurrentWindow().setTheme(choice === "system" ? null : choice);
  } catch (e) {
    console.error("Could not set the window theme", e);
  }
}

/** Blocked storage throws on access, which means no choice was kept. */
function readChoice(): ThemeChoice {
  try {
    return THEMES.find((t) => t === localStorage.getItem(KEY)) ?? "system";
  } catch {
    return "system";
  }
}

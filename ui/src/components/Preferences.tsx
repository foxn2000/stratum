import { type Locale, useMessages } from "../lib/i18n";
import { type ThemeChoice, THEMES } from "../lib/theme";
import { Icon, type IconName } from "./Icon";

const THEME_ICONS: Record<ThemeChoice, IconName> = { light: "sun", dark: "moon", system: "monitor" };
/** Each language is named in itself, so the switch is readable whichever one is on. */
const LANGUAGES: [Locale, label: string, name: string][] = [
  ["en", "EN", "English"],
  ["ja", "日本語", "日本語"],
];

/** Shows words where the header has room and icons where it does not. */
export function ThemeSwitch({ theme, onTheme }: { theme: ThemeChoice; onTheme: (theme: ThemeChoice) => void }) {
  const t = useMessages();
  return (
    <div className="segmented themes" role="group" aria-label={t.themeSwitch}>
      {THEMES.map((value) => (
        <button key={value} aria-label={t.theme[value]} title={t.palette.theme[value]} aria-pressed={theme === value} onClick={() => onTheme(value)}>
          <Icon name={THEME_ICONS[value]} size={14} />
          <span>{t.theme[value]}</span>
        </button>
      ))}
    </div>
  );
}

export function LanguageSwitch({ onLocale }: { onLocale: (locale: Locale) => void }) {
  const t = useMessages();
  return (
    <div className="segmented" role="group" aria-label={t.languageSwitch}>
      {LANGUAGES.map(([value, label, name]) => (
        <button key={value} lang={value} aria-label={name} title={name} aria-pressed={t.locale === value} onClick={() => onLocale(value)}>
          {label}
        </button>
      ))}
    </div>
  );
}

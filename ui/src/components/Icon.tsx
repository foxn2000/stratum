const PATHS = {
  terminal: "M3 4.5l3.5 3.5L3 11.5M8 12h5",
  file: "M4 2h5l3.5 3.5V14H4zM9 2v3.5h3.5",
  edit: "M3 13l.7-2.9L10.9 2.9l2.2 2.2L5.9 12.3z",
  search: "M7 11.5a4.5 4.5 0 1 0 0-9 4.5 4.5 0 0 0 0 9zM10.3 10.3L14 14",
  branch: "M4.5 5v6M4.5 5a1.5 1.5 0 1 0 0-3 1.5 1.5 0 0 0 0 3zM4.5 14a1.5 1.5 0 1 0 0-3 1.5 1.5 0 0 0 0 3zM11.5 6.5a1.5 1.5 0 1 0 0-3 1.5 1.5 0 0 0 0 3zM11.5 6.5c0 2.5-7 1.5-7 4.5",
  globe: "M8 14A6 6 0 1 0 8 2a6 6 0 0 0 0 12zM2 8h12M8 2c4 4 4 8 0 12M8 2C4 6 4 10 8 14",
  tool: "M3 4h10M3 8h10M3 12h6",
  chevron: "M6 4l4 4-4 4",
  sidebar: "M2.5 3h11v10h-11zM6.5 3v10",
  inspector: "M2.5 3h11v10h-11zM9.5 3v10",
  all: "M2.5 4h11M2.5 8h11M2.5 12h11",
  live: "M1.5 8h3l2-5 3 10 2-5h3",
  warning: "M8 2.5l6 11H2zM8 6.5v3.5M8 11.9v.1",
  import: "M8 2v8M4.8 7L8 10.2 11.2 7M2.5 13.5h11",
  sun: "M8 11a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM8 1v1.5M8 13.5V15M1 8h1.5M13.5 8H15M3 3l1.1 1.1M11.9 11.9L13 13M3 13l1.1-1.1M11.9 4.1L13 3",
  moon: "M13.5 9.5A6 6 0 0 1 6.5 2.5a6 6 0 1 0 7 7z",
  monitor: "M2 3h12v8H2zM5.5 13.5h5M8 11v2.5",
  folder: "M2 4.5V13h12V5H7.8L6.3 3H2z",
  close: "M4 4l8 8M12 4l-8 8",
  copy: "M5.5 5.5h8v8h-8zM3 10.5h-.5v-8h8V3",
  play: "M5 3.5v9l7.5-4.5z",
  stop: "M4 4h8v8H4z",
  down: "M8 3v10M4 9l4 4 4-4",
} as const;

export type IconName = keyof typeof PATHS;

export function Icon({ name, size = 16 }: { name: IconName; size?: number }) {
  return (
    <svg className="icon" width={size} height={size} viewBox="0 0 16 16" aria-hidden="true">
      <path d={PATHS[name]} fill="none" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

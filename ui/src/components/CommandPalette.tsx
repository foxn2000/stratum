import { type ReactNode, useEffect, useRef, useState } from "react";
import type { SearchHit, SessionSummary } from "../api";
import { useApi } from "../lib/api-context";
import { useAsync, useDebounced } from "../lib/hooks";
import { type Messages, useMessages } from "../lib/i18n";
import { Dialog } from "./Dialog";
import { HarnessMark } from "./HarnessMark";
import { Highlight } from "./RichText";

export interface Command {
  label: string;
  /** Extra words that find it, such as its name in the other language. */
  terms?: string;
  keys?: string;
  run: () => void;
}

interface Item {
  key: string;
  group: keyof Messages["palette"]["group"];
  content: ReactNode;
  run: () => void;
}

interface Props {
  commands: Command[];
  onOpen: (sessionId: string, step?: number) => void;
  onClose: () => void;
}

export function CommandPalette({ commands, onOpen, onClose }: Props) {
  const api = useApi();
  const t = useMessages();
  const [query, setQuery] = useState("");
  const [cursor, setCursor] = useState(0);
  const listRef = useRef<HTMLDivElement>(null);
  const q = useDebounced(query.trim(), 60);
  const { data, error } = useAsync(
    async () => {
      const [sessions, hits] = await Promise.all([
        api.listSessions({ query: q || undefined, limit: 6 }),
        q.length > 1 ? api.searchGlobal(q, undefined, 20) : [],
      ]);
      return { sessions: sessions.sessions, hits };
    },
    q,
  );

  const wanted = query.trim().toLowerCase();
  const items: Item[] = [
    ...commands
      .filter((c) => `${c.label}\n${c.terms ?? ""}`.toLowerCase().includes(wanted))
      .map((c) => ({ key: c.label, group: "commands" as const, run: c.run, content: <CommandItem command={c} /> })),
    ...(data?.sessions ?? []).map((s) => ({ key: s.id, group: "trajectories" as const, run: () => onOpen(s.id), content: <SessionItem session={s} query={q} /> })),
    ...(data?.hits ?? []).map((h) => ({
      key: `${h.session_id}#${h.event_index}`,
      group: "steps" as const,
      run: () => onOpen(h.session_id, h.event_index),
      content: <HitItem hit={h} query={q} />,
    })),
  ];
  // With a query, matching trajectories matter more than commands.
  if (wanted) items.sort((a, b) => Number(a.group === "commands") - Number(b.group === "commands"));
  const active = Math.min(cursor, items.length - 1);

  useEffect(() => {
    listRef.current?.querySelector("[aria-selected=true]")?.scrollIntoView({ block: "nearest" });
  }, [active]);

  const choose = (item: Item | undefined) => {
    if (!item) return;
    onClose();
    item.run();
  };

  return (
    <Dialog label={t.palette.label} className="palette" onClose={onClose}>
      <input
        autoFocus
        value={query}
        onChange={(e) => {
          setQuery(e.target.value);
          setCursor(0);
        }}
        onKeyDown={(e) => {
          if (e.nativeEvent.isComposing) return;
          const delta = e.key === "ArrowDown" ? 1 : e.key === "ArrowUp" ? -1 : 0;
          if (delta && items.length) {
            e.preventDefault();
            setCursor((active + delta + items.length) % items.length);
          } else if (e.key === "Enter") {
            e.preventDefault();
            choose(items[active]);
          }
        }}
        placeholder={t.palette.placeholder}
        role="combobox"
        aria-expanded="true"
        aria-controls="palette-list"
        aria-activedescendant={active >= 0 ? `palette-${active}` : undefined}
        spellCheck={false}
      />
      <div className="palette-list" id="palette-list" role="listbox" ref={listRef}>
        {items.map((item, i) => (
          <div key={item.key}>
            {item.group !== items[i - 1]?.group && <h3>{t.palette.group[item.group]}</h3>}
            <div
              id={`palette-${i}`}
              role="option"
              aria-selected={i === active}
              className="palette-item"
              onPointerMove={() => i !== active && setCursor(i)}
              onClick={() => choose(item)}
            >
              {item.content}
            </div>
          </div>
        ))}
        {items.length === 0 && <p className="note">{error ? t.palette.failed(error) : t.palette.noMatch(query)}</p>}
      </div>
    </Dialog>
  );
}

function CommandItem({ command }: { command: Command }) {
  return (
    <>
      <span className="grow">{command.label}</span>
      {command.keys && <kbd>{command.keys}</kbd>}
    </>
  );
}

function SessionItem({ session: s, query }: { session: SessionSummary; query: string }) {
  const t = useMessages();
  return (
    <>
      <HarnessMark harness={s.harness} />
      <span className="grow truncate">
        <Highlight text={s.title} query={query} />
      </span>
      <span className="num muted">{t.relativeTime(s.started_at_ms)}</span>
    </>
  );
}

function HitItem({ hit, query }: { hit: SearchHit; query: string }) {
  const t = useMessages();
  return (
    <>
      <HarnessMark harness={hit.harness} />
      <span className="grow hit">
        <span className="truncate">
          <Highlight text={hit.snippet} query={query} />
        </span>
        <span className="truncate muted">{hit.title || t.harness(hit.harness)}</span>
      </span>
    </>
  );
}

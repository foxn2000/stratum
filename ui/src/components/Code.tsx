import { useState } from "react";
import { bytes } from "../lib/format";
import { useMessages } from "../lib/i18n";

const LINE_CAP = 1000;

export function DiffView({ diff }: { diff: string }) {
  const { shown, rest, showAll } = useCapped(diff);
  return (
    <>
      <pre className="diff">
        {shown.map((line, i) => (
          <span key={i} data-line={lineKind(line)}>
            {line || " "}
          </span>
        ))}
      </pre>
      {rest > 0 && <MoreLines rest={rest} onClick={showAll} />}
    </>
  );
}

export function Output({ text }: { text: string }) {
  const { shown, rest, showAll } = useCapped(text);
  return (
    <>
      <pre>{shown.join("\n")}</pre>
      {rest > 0 && <MoreLines rest={rest} onClick={showAll} />}
    </>
  );
}

export function Truncated({ byteLength }: { byteLength: number }) {
  const t = useMessages();
  return <p className="note">{t.trace.preview(bytes(byteLength))}</p>;
}

function MoreLines({ rest, onClick }: { rest: number; onClick: () => void }) {
  const t = useMessages();
  return (
    <button className="link" onClick={onClick}>
      {t.trace.moreLines(rest)}
    </button>
  );
}

function useCapped(text: string) {
  const [all, setAll] = useState(false);
  const lines = text.replace(/\n$/, "").split("\n");
  const shown = all ? lines : lines.slice(0, LINE_CAP);
  return { shown, rest: lines.length - shown.length, showAll: () => setAll(true) };
}

function lineKind(line: string) {
  if (line.startsWith("+++") || line.startsWith("---")) return "file";
  if (line.startsWith("@@")) return "hunk";
  if (line.startsWith("+")) return "add";
  if (line.startsWith("-")) return "del";
  return undefined;
}

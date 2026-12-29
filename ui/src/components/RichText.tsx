import { memo, type ReactNode } from "react";

/** The small part of Markdown agents use in prose: fences, inline code and bold. Never parses HTML. */
export const RichText = memo(function RichText({ text }: { text: string }) {
  return text
    .split(/```[^\n]*\n([\s\S]*?)(?:```|$)/)
    .map((part, i) =>
      i % 2 ? (
        <pre key={i}>{part.trimEnd()}</pre>
      ) : (
        part.split(/\n\s*\n/).map((p, j) => p.trim() && <p key={`${i}.${j}`}>{inline(p.trim())}</p>)
      ),
    );
});

function inline(text: string): ReactNode[] {
  return text.split(/(`[^`\n]+`|\*\*[^*\n]+\*\*)/).map((s, i) => {
    if (i % 2 === 0) return s;
    return s.startsWith("`") ? <code key={i}>{s.slice(1, -1)}</code> : <strong key={i}>{s.slice(2, -2)}</strong>;
  });
}

/** Marks case-insensitive matches of `query` in a search snippet. */
export function Highlight({ text, query }: { text: string; query: string }) {
  const clean = text.replace(/<\/?(?:mark|b)>/g, "");
  const terms = query.trim().split(/\s+/).filter(Boolean).map((t) => t.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
  if (terms.length === 0) return clean;
  return clean.split(new RegExp(`(${terms.join("|")})`, "gi")).map((s, i) => (i % 2 ? <mark key={i}>{s}</mark> : s));
}

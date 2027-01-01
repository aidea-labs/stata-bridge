import { Fragment, useEffect, useRef } from "react";

export function CommandOutput({
  command,
  lines,
  exit,
}: {
  command: string;
  lines: string[];
  exit: number | undefined;
}) {
  const scroll = useRef<HTMLPreElement>(null);
  useEffect(() => {
    if (scroll.current) scroll.current.scrollTop = scroll.current.scrollHeight;
  }, [lines, exit]);
  return (
    <div className="overflow-hidden rounded-lg border border-sidebar-border bg-sidebar font-mono text-caption select-text">
      <div className="flex items-start gap-2 px-3 py-2.5">
        <span className="select-none text-muted-foreground" aria-hidden>
          $
        </span>
        <code className="min-w-0 whitespace-pre-wrap wrap-anywhere text-pretty">
          {command.split("/").map((part, i) => (
            <Fragment key={i}>
              {i > 0 && (
                <>
                  /<wbr />
                </>
              )}
              {i > 0 && part.startsWith("stata-mcp") ? (
                <span className="whitespace-nowrap">{part}</span>
              ) : (
                part
              )}
            </Fragment>
          ))}
        </code>
      </div>
      {(lines.length > 0 || exit !== undefined) && (
        <pre
          ref={scroll}
          role="log"
          className="max-h-44 overflow-auto border-t border-sidebar-border px-3 py-2.5 whitespace-pre-wrap wrap-anywhere"
        >
          {lines.join("\n")}
          {exit !== undefined && (
            <span
              className={
                exit === 0
                  ? "block text-emerald-700 dark:text-emerald-300"
                  : "block text-red-700 dark:text-red-300"
              }
            >
              exit {exit}
            </span>
          )}
        </pre>
      )}
    </div>
  );
}

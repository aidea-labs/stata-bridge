import { useText } from "@/lib/language";
import { PathText } from "./SettingsPage";

export function ConfigDiff({ path, diff }: { path: string; diff: string }) {
  const t = useText();
  return (
    <div className="overflow-hidden rounded-lg border border-sidebar-border text-caption">
      <div className="flex items-center justify-between gap-3 bg-sidebar px-3 py-2 text-muted-foreground">
        <PathText path={path} />
        <span className="shrink-0">{t.agentDiff}</span>
      </div>
      <pre
        aria-label={t.agentDiff}
        className="select-text overflow-auto whitespace-pre-wrap font-mono wrap-anywhere"
      >
        {diff
          .trimEnd()
          .split("\n")
          .map((line, i) => {
            const kind = line[0];
            const style =
              kind === "+"
                ? "bg-emerald-500/10 text-emerald-800 dark:text-emerald-300"
                : kind === "-"
                  ? "bg-red-500/10 text-red-800 dark:text-red-300"
                  : kind === "@"
                    ? "bg-sky-500/10 text-sky-800 dark:text-sky-300"
                    : "text-muted-foreground";
            return (
              <span key={i} className={"block min-h-5 px-3 py-0.5 " + style}>
                {line}
              </span>
            );
          })}
      </pre>
    </div>
  );
}

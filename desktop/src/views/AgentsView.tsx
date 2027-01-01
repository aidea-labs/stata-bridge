import { useEffect, useId, useState } from "react";
import { Bot, Check, ChevronDown, Copy, Play, Terminal } from "lucide-react";
import openai from "@lobehub/icons-static-svg/icons/openai.svg";
import claude from "@lobehub/icons-static-svg/icons/claudecode-color.svg";
import deepseek from "@lobehub/icons-static-svg/icons/deepseek-color.svg";
import { AgentCard } from "@/components/common/AgentCard";
import { CommandOutput } from "@/components/common/CommandOutput";
import { ConfigDiff } from "@/components/common/ConfigDiff";
import { SettingsPage } from "@/components/common/SettingsPage";
import { Button } from "@/components/ui/button";
import { desktop, type Agent, type AgentPreview } from "@/lib/desktop";
import { useText } from "@/lib/language";

const clients = [
  { id: "codex", name: "OpenAI Codex", icon: openai },
  { id: "claude", name: "Claude Code", icon: claude },
  { id: "deepseek", name: "DeepSeek Harness", icon: deepseek },
] as const;

function agentError(error: unknown) {
  switch (error) {
    case "agentFailed":
    case "agentMissing":
    case "agentNotVerified":
    case "agentTimeout":
    case "agentBusy":
    case "agentInvalid":
    case "agentConflict":
    case "agentChanged":
    case "agentWrite":
    case "coreMissing":
      return error;
    default:
      return "agentRead";
  }
}

function CopyButton({
  text,
  label,
  iconOnly = false,
}: {
  text: string;
  label: string;
  iconOnly?: boolean;
}) {
  const t = useText();
  const [feedback, setFeedback] = useState<"copied" | "copyFailed">();
  async function copy() {
    try {
      await navigator.clipboard.writeText(text);
      setFeedback("copied");
    } catch {
      setFeedback("copyFailed");
    }
  }
  return (
    <Button
      variant={iconOnly ? "ghost" : "outline"}
      className={iconOnly ? "px-2" : ""}
      aria-label={label}
      title={feedback ? t[feedback] : label}
      onClick={copy}
      onBlur={() => setFeedback(undefined)}
    >
      {feedback === "copied" ? <Check /> : <Copy />}
      {feedback ? <span role="status">{t[feedback]}</span> : !iconOnly && label}
    </Button>
  );
}

function Troubleshoot({
  client,
  command,
  problem,
}: {
  client: (typeof clients)[number];
  command: string;
  problem: string;
}) {
  const t = useText();
  const [open, setOpen] = useState(false);
  const [state, setState] = useState<"opening" | "sent" | "failed">();
  const prompt = t.agentTrouble(client.name, command, problem);
  const canLaunch = client.id !== "deepseek" && problem !== t.agentMissing;
  async function send() {
    setState("opening");
    try {
      await desktop.openAgentHelp(client.id, prompt);
      setState("sent");
    } catch {
      setState("failed");
    }
  }
  return (
    <div className="space-y-2">
      <Button aria-expanded={open} onClick={() => setOpen(!open)}>
        {canLaunch ? t.agentAsk(client.name) : t.agentHelp}
      </Button>
      {open && (
        <div className="space-y-2 rounded-lg bg-sidebar p-3">
          <p className="select-text text-label whitespace-pre-wrap wrap-anywhere">
            {prompt}
          </p>
          <div className="flex flex-wrap justify-end gap-2">
            <CopyButton text={prompt} label={t.copyPrompt} />
            {canLaunch && (
              <Button
                variant="primary"
                disabled={state === "opening" || state === "sent"}
                onClick={send}
              >
                <Terminal />
                {state === "sent" ? t.agentSent : t.agentSend}
              </Button>
            )}
          </div>
          {state === "failed" && (
            <p role="alert" className="text-label">
              {t.agentTerminal}
            </p>
          )}
        </div>
      )}
    </div>
  );
}

function ClientSetup({
  client,
  command,
}: {
  client: (typeof clients)[number];
  command: string;
}) {
  const t = useText();
  const agent: Agent = client.id;
  const diffId = useId();
  const [expanded, setExpanded] = useState(agent !== "deepseek");
  const [view, setView] = useState<AgentPreview>();
  const [error, setError] = useState<ReturnType<typeof agentError>>();
  const [attempt, setAttempt] = useState(0);
  const [saving, setSaving] = useState(false);
  const [applied, setApplied] = useState(false);
  const [lines, setLines] = useState<string[]>([]);
  const [exit, setExit] = useState<number>();
  const [executed, setExecuted] = useState<string>();
  useEffect(() => {
    let active = true;
    desktop.previewAgent(agent).then(
      (p) => {
        if (active) setView(p);
      },
      (cause) => {
        if (active) setError(agentError(cause));
      },
    );
    return () => {
      active = false;
    };
  }, [agent, attempt]);
  function refresh() {
    setView(undefined);
    setError(undefined);
    setExit(undefined);
    setLines([]);
    setExecuted(undefined);
    setApplied(false);
    setAttempt((a) => a + 1);
  }
  async function apply() {
    if (!view || saving || view.configured) return;
    setSaving(true);
    setError(undefined);
    setExit(undefined);
    setLines([]);
    try {
      if (view.cli) {
        setExecuted(view.cli);
        const result = await desktop.runAgent(agent, view.revision, (line) =>
          setLines((old) => [...old, line]),
        );
        setExit(result.exitCode);
        if (!result.preview || result.exitCode !== 0) {
          setError("agentFailed");
          return;
        }
        setView(result.preview);
      } else {
        setView(await desktop.applyAgent(agent, view.revision));
      }
      setApplied(true);
    } catch (cause) {
      setError(agentError(cause));
    } finally {
      setSaving(false);
    }
  }
  const cli = view?.cli ?? executed;
  // Summarize known diagnostics without passing through arbitrary terminal text.
  function failureSummary() {
    if (!error) return;
    if (exit === undefined || exit === 0) return t[error];
    const log = lines.join("\n");
    const detail = /already exists|already registered/i.test(log)
      ? t.agentDuplicate
      : /permission denied|access denied|EACCES/i.test(log)
        ? t.agentPermission
        : /parse error|invalid (toml|json)|failed to parse/i.test(log)
          ? t.agentInvalid
          : "";
    return [t.agentExit(exit), detail].filter(Boolean).join(" · ");
  }
  const problem = failureSummary();
  const needsRefresh =
    error &&
    (!view ||
      [
        "agentChanged",
        "agentConflict",
        "agentRead",
        "agentInvalid",
        "agentNotVerified",
      ].includes(error));
  return (
    <AgentCard
      name={client.name}
      icon={
        <img
          src={client.icon}
          alt=""
          className={agent === "codex" ? "dark:invert" : undefined}
        />
      }
      action={
        <div className="flex items-center gap-1">
          {agent === "deepseek" && view && !view.configured && (
            <Button
              variant="ghost"
              aria-expanded={expanded}
              aria-controls={diffId}
              onClick={() => setExpanded(!expanded)}
            >
              <ChevronDown className={expanded ? "rotate-180" : ""} />
              {t.agentDiff}
            </Button>
          )}
          {cli && <CopyButton text={cli} label={t.agentCopy} iconOnly />}
          {needsRefresh ? (
            <Button onClick={refresh}>{t.agentRetry}</Button>
          ) : view?.configured ? (
            <span className="flex items-center gap-1 text-label">
              <Check className="size-4 text-emerald-600" />
              {t.agentReady}
            </span>
          ) : (
            view && (
              <Button disabled={saving} onClick={apply}>
                {cli && !error && <Play />}
                {saving
                  ? cli
                    ? t.agentRunning
                    : t.agentApplying
                  : error
                    ? t.retry
                    : cli
                      ? t.agentRun
                      : t.agentApply}
              </Button>
            )
          )}
        </div>
      }
    >
      {cli ? (
        <CommandOutput command={cli} lines={lines} exit={exit} />
      ) : view?.configured ? (
        <details className="text-label">
          <summary className="cursor-pointer text-muted-foreground">
            {t.agentConfig}
          </summary>
          <pre className="mt-2 select-text rounded-lg bg-sidebar p-3 text-caption whitespace-pre-wrap wrap-anywhere">
            {view.after}
          </pre>
        </details>
      ) : view ? (
        <div id={diffId} hidden={!expanded}>
          <ConfigDiff path={view.path} diff={view.diff} />
        </div>
      ) : (
        !error && <p className="text-label">{t.loading}</p>
      )}
      {applied && (
        <p role="status" className="text-label text-muted-foreground">
          {t.agentApplied}
        </p>
      )}
      {problem && (
        <>
          <p role="alert" className="text-label text-red-700 dark:text-red-300">
            {problem}
          </p>
          <Troubleshoot
            client={client}
            command={cli || view?.after || command}
            problem={problem}
          />
        </>
      )}
    </AgentCard>
  );
}

function OtherClients({ command }: { command: string }) {
  const t = useText();
  const prompt = t.agentPrompt(command);
  return (
    <AgentCard
      name="Others"
      icon={<Bot className="size-6" />}
      action={<CopyButton text={prompt} label={t.copyPrompt} />}
    >
      <p className="select-text rounded-lg bg-sidebar px-3 py-2.5 text-body wrap-anywhere">
        {prompt}
      </p>
    </AgentCard>
  );
}

export function AgentsView() {
  const t = useText();
  const [command, setCommand] = useState<string | null>();
  useEffect(() => {
    desktop.agentCommand().then(setCommand, () => setCommand(null));
  }, []);
  return (
    <SettingsPage title={t.agents}>
      {command ? (
        <div className="grid min-w-0 grid-cols-1 gap-3 compact:gap-2">
          {clients.map((client) => (
            <ClientSetup key={client.id} client={client} command={command} />
          ))}
          <OtherClients command={command} />
        </div>
      ) : (
        <p role="status">{command === null ? t.coreMissing : t.loading}</p>
      )}
    </SettingsPage>
  );
}

import { Fragment, type ReactNode } from "react";
import { Button } from "@/components/ui/button";
import { useText } from "@/lib/language";

export function SettingsPage({
  title,
  action,
  children,
}: {
  title: string;
  action?: ReactNode;
  children: ReactNode;
}) {
  return (
    <div className="mx-auto flex w-full max-w-3xl flex-col gap-7 px-6 pt-4 pb-10 lg:px-10 compact:gap-4 compact:py-2">
      <div className="flex items-center justify-between gap-3">
        <h1 className="text-title">{title}</h1>
        {action}
      </div>
      {children}
    </div>
  );
}

export function ConfigError({ retry }: { retry: () => void }) {
  const t = useText();
  return (
    <div className="flex items-center justify-between gap-3 px-5 py-4">
      <span role="alert" className="text-label text-red-600 dark:text-red-400">
        {t.readConfig}
      </span>
      <Button onClick={retry}>{t.retry}</Button>
    </div>
  );
}

export function PathText({ path }: { path: string }) {
  return (
    <code
      dir="ltr"
      title={path}
      className="block select-text font-mono text-caption wrap-anywhere"
    >
      {path.split("/").map((segment, index) => (
        <Fragment key={index}>
          {index > 0 && (
            <>
              /<wbr />
            </>
          )}
          {segment}
        </Fragment>
      ))}
    </code>
  );
}

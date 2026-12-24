import type { ComponentProps, FormEvent, ReactNode } from "react";

export function Section({ title, status, children }: { title: string; status?: string; children: ReactNode }) {
  return (
    <details className="rounded-xl border border-divider">
      <summary className="flex min-h-14 cursor-pointer flex-wrap items-center justify-between gap-2 px-4 py-2 font-semibold">
        {title}
        <span className="rounded-full bg-surface px-2.5 text-sm text-muted">{status}</span>
      </summary>
      <div className="grid gap-3 border-t border-divider p-4">{children}</div>
    </details>
  );
}

export function Select({ label, children, ...props }: ComponentProps<"select"> & { label: string }) {
  return (
    <label className="grid gap-1.5 font-semibold">
      {label}
      <select className="h-12 rounded-lg border border-line bg-bg px-3 font-normal" {...props}>
        {children}
      </select>
    </label>
  );
}

/** Hands the named fields to `save`, and clears the form if it succeeds. */
export function submitter(save: (values: Record<string, string>) => Promise<boolean>, reset = false) {
  return async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = event.currentTarget;
    const values = Object.fromEntries(new FormData(form)) as Record<string, string>;
    if ((await save(values)) && reset) form.reset();
  };
}

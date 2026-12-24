import { useEffect, useRef, type ReactNode } from "react";
import { ApiError } from "../lib/api";

/** One voter screen. Its heading takes focus, so a screen reader hears the step. */
export function Screen({
  title,
  lead,
  centered = false,
  children,
}: {
  title: string;
  lead?: ReactNode;
  /** A screen that only asks the voter to wait, drawn as a centered card. */
  centered?: boolean;
  children?: ReactNode;
}) {
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    window.scrollTo(0, 0);
    heading.current?.focus({ preventScroll: true });
  }, [title]);
  return (
    <section
      className={`grid gap-4 ${centered ? "rounded-xl border border-divider px-5 py-12 text-center" : ""}`}
    >
      <div className={centered ? "grid gap-2" : ""}>
        <h1 ref={heading} tabIndex={-1} className="text-2xl font-bold break-words outline-none">
          {title}
        </h1>
        {lead && <p className={centered ? "" : "text-muted"}>{lead}</p>}
      </div>
      {children}
    </section>
  );
}

const TONES = { warn: "bg-warnbg text-warn", err: "bg-errbg text-err" };

export function Note({
  tone = "err",
  children,
}: {
  tone?: keyof typeof TONES;
  children: ReactNode;
}) {
  return (
    <p role="alert" className={`rounded-lg px-4 py-3 font-semibold ${TONES[tone]}`}>
      {children}
    </p>
  );
}

export function errorText(error: unknown): string {
  return error instanceof ApiError
    ? error.message
    : "Cannot reach the server. Check the Wi-Fi and try again.";
}

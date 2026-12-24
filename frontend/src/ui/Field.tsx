import { useId, type InputHTMLAttributes } from "react";

/** A labelled input. The label sits above; an error is read with the input. */
export function Field({
  label,
  hint,
  error,
  className = "",
  ...props
}: InputHTMLAttributes<HTMLInputElement> & { label: string; hint?: string; error?: string }) {
  const id = useId();
  const errorId = `${id}-error`;
  const hintId = `${id}-hint`;
  const describedBy = [hint && hintId, error && errorId].filter(Boolean).join(" ");
  return (
    <div className="grid gap-1.5">
      <label htmlFor={id} className="font-semibold">
        {label}
      </label>
      {hint && (
        <p id={hintId} className="text-sm text-muted">
          {hint}
        </p>
      )}
      <input
        id={id}
        aria-invalid={error ? true : undefined}
        aria-describedby={describedBy || undefined}
        // `appearance-none` and `min-w-0` keep date inputs the same size on iPhones.
        className={`h-12 w-full min-w-0 appearance-none rounded-lg border bg-bg px-3.5 text-left ${error ? "border-err" : "border-line"} ${className}`}
        {...props}
      />
      {error && (
        <p id={errorId} className="text-sm font-semibold text-err">
          {error}
        </p>
      )}
    </div>
  );
}

import { useId, type InputHTMLAttributes } from "react";

/** A labelled input. The label sits above; an error is read with the input. */
export function Field({
  label,
  error,
  className = "",
  ...props
}: InputHTMLAttributes<HTMLInputElement> & { label: string; error?: string }) {
  const id = useId();
  const errorId = `${id}-error`;
  return (
    <div className="grid gap-1.5">
      <label htmlFor={id} className="font-semibold">
        {label}
      </label>
      <input
        id={id}
        aria-invalid={error ? true : undefined}
        aria-describedby={error ? errorId : undefined}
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

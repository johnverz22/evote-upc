import type { ButtonHTMLAttributes } from "react";

/** One `primary` action per screen; everything else is `secondary`. */
export function Button({
  variant = "primary",
  type = "button",
  className = "",
  ...props
}: ButtonHTMLAttributes<HTMLButtonElement> & { variant?: "primary" | "secondary" }) {
  const look = variant === "primary" ? "border-primary bg-primary text-on" : "border-line";
  return (
    <button
      type={type}
      className={`inline-flex h-12 cursor-pointer items-center justify-center gap-2 rounded-lg border px-5 font-semibold disabled:cursor-not-allowed disabled:opacity-50 ${look} ${className}`}
      {...props}
    />
  );
}

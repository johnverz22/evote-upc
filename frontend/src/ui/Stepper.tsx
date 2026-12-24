/** Where a person is in a fixed sequence. `current` counts from zero. */
export function Stepper({ steps, current }: { steps: string[]; current: number }) {
  return (
    <div className="grid gap-2">
      <p className="font-semibold">
        Step {current + 1} of {steps.length}: {steps[current]}
      </p>
      <ol className="flex gap-1">
        {steps.map((step, index) => (
          <li
            key={step}
            aria-current={index === current ? "step" : undefined}
            className={`h-2 flex-1 rounded-full ${index <= current ? "bg-secondary" : "bg-divider"}`}
          >
            <span className="sr-only">
              {step}
              {index < current ? ", done" : ""}
            </span>
          </li>
        ))}
      </ol>
    </div>
  );
}

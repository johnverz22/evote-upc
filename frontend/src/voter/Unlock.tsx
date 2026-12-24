import { useMutation } from "@tanstack/react-query";
import { useRef } from "react";
import { api, ApiError } from "../lib/api";
import type { OkBody } from "../lib/types";
import { Button } from "../ui/Button";
import { Field } from "../ui/Field";
import { errorText, Screen } from "./Screen";

export function Unlock({
  position,
  onChange,
}: {
  position: string;
  onChange: () => Promise<unknown>;
}) {
  const input = useRef<HTMLFormElement>(null);
  const unlock = useMutation({
    mutationFn: async (pin: string) => {
      await api<OkBody>("/api/voter/unlock", { pin });
      await onChange();
    },
    onError: (error) => {
      const field = input.current?.elements.namedItem("pin") as HTMLInputElement | null;
      if (field) field.value = "";
      field?.focus();
      // Locked, revoked and the like change which screen this phone shows.
      if (error instanceof ApiError && error.status !== 422) void onChange();
    },
  });
  return (
    <Screen title="Enter your PIN" lead={`${position} is open for voting`}>
      <form
        ref={input}
        className="grid gap-4"
        onSubmit={(event) => {
          event.preventDefault();
          const pin = String(new FormData(event.currentTarget).get("pin"));
          if (!unlock.isPending) unlock.mutate(pin);
        }}
      >
        <Field
          label="PIN"
          name="pin"
          type="password"
          required
          inputMode="numeric"
          pattern="[0-9]{4}"
          title="Four numbers"
          maxLength={4}
          autoComplete="current-password"
          enterKeyHint="go"
          error={unlock.error ? errorText(unlock.error) : undefined}
        />
        <Button type="submit" className="w-full text-lg" disabled={unlock.isPending}>
          {unlock.isPending ? "Checking…" : "Show my ballot"}
        </Button>
      </form>
    </Screen>
  );
}

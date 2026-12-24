import { useState, type FormEvent } from "react";
import { api } from "../lib/api";
import { Button } from "../ui/Button";
import { Field } from "../ui/Field";

export default function SignIn({ firstRun, onDone }: { firstRun: boolean; onDone: () => void }) {
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [show, setShow] = useState(false);

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const data = new FormData(event.currentTarget);
    setBusy(true);
    setError("");
    try {
      await api(firstRun ? "/api/auth/setup-operator" : "/api/auth/login", {
        username: data.get("username"),
        password: data.get("password"),
      });
      onDone();
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : "Could not sign in.");
      setBusy(false);
    }
  };

  return (
    <main className="mx-auto max-w-md px-4 py-10">
      <form onSubmit={submit} className="grid gap-4">
        <h1 className="text-2xl font-bold">
          {firstRun ? "Create the operator account" : "Operator sign in"}
        </h1>
        <Field label="Username" name="username" autoComplete="username" autoCapitalize="none" spellCheck={false} required />
        <Field
          label="Password"
          name="password"
          type={show ? "text" : "password"}
          autoComplete={firstRun ? "new-password" : "current-password"}
          required
        />
        <label className="flex min-h-10 items-center gap-2">
          <input type="checkbox" checked={show} onChange={(e) => setShow(e.target.checked)} />
          Show password
        </label>
        {error && (
          <p role="alert" className="rounded-lg bg-errbg px-4 py-3 font-semibold text-err">
            {error}
          </p>
        )}
        <Button type="submit" disabled={busy}>
          {firstRun ? "Create account" : "Sign in"}
        </Button>
      </form>
    </main>
  );
}

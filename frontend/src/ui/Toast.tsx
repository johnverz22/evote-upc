import { createContext, useCallback, useContext, useRef, useState, type ReactNode } from "react";

type Tone = "ok" | "err";
interface Toast {
  id: number;
  tone: Tone;
  message: string;
}

const ToastContext = createContext<((message: string, tone?: Tone) => void) | null>(null);

/** Shows a short message. Success goes away by itself; an error stays until closed. */
export function useToast() {
  const show = useContext(ToastContext);
  if (!show) throw new Error("useToast needs a ToastProvider");
  return show;
}

export function ToastProvider({ children }: { children: ReactNode }) {
  const [toasts, setToasts] = useState<Toast[]>([]);
  const nextId = useRef(0);

  const remove = useCallback((id: number) => {
    setToasts((current) => current.filter((toast) => toast.id !== id));
  }, []);

  const show = useCallback(
    (message: string, tone: Tone = "ok") => {
      const id = ++nextId.current;
      setToasts((current) => [...current, { id, tone, message }]);
      if (tone === "ok") window.setTimeout(() => remove(id), 5000);
    },
    [remove],
  );

  return (
    <ToastContext.Provider value={show}>
      {children}
      {/* Always present, so screen readers hear what is added to it. */}
      <div
        aria-live="polite"
        className="pointer-events-none fixed inset-x-4 bottom-4 z-10 mx-auto grid max-w-md gap-2"
      >
        {toasts.map((toast) => (
          <div
            key={toast.id}
            className={`pointer-events-auto flex items-center gap-3 rounded-lg py-1 pr-1 pl-4 font-semibold ${toast.tone === "ok" ? "bg-okbg text-ok" : "bg-errbg text-err"}`}
          >
            <p className="grow py-2">{toast.message}</p>
            <button
              type="button"
              aria-label="Close message"
              className="h-10 w-10 cursor-pointer rounded-md text-xl"
              onClick={() => remove(toast.id)}
            >
              ×
            </button>
          </div>
        ))}
      </div>
    </ToastContext.Provider>
  );
}

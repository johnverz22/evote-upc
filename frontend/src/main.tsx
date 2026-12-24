import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { StrictMode, Suspense, lazy } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter, Route, Routes } from "react-router";
import "./index.css";
import { ToastProvider } from "./ui/Toast";

// Separate bundles, so phones never download operator or display code.
const VoterHome = lazy(() => import("./pages/VoterHome"));
const OperatorHome = lazy(() => import("./pages/OperatorHome"));

const Results = lazy(() => import("./pages/Results"));
const Display = lazy(() => import("./pages/Display"));

const queryClient = new QueryClient();

// The server keeps the app under `/app` while the old pages own `/` (until T7).
// The dev server serves it at the root.
const basename = /^\/app(\/|$)/.test(window.location.pathname) ? "/app" : "/";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <QueryClientProvider client={queryClient}>
      <BrowserRouter basename={basename}>
        <ToastProvider>
          <Suspense fallback={<p className="p-4">Loading…</p>}>
            <Routes>
              <Route path="/" element={<VoterHome />} />
              <Route path="/results" element={<Results />} />
              <Route path="/display" element={<Display />} />
              <Route path="/operator/*" element={<OperatorHome />} />
              <Route path="*" element={<p className="p-4">Page not found.</p>} />
            </Routes>
          </Suspense>
        </ToastProvider>
      </BrowserRouter>
    </QueryClientProvider>
  </StrictMode>,
);

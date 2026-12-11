import React, { Suspense, lazy } from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import "./styles.css";

// A popped-out workspace window loads the same page with `?panel=<session id>`.
const panelSession = new URLSearchParams(window.location.search).get("panel");
const PanelWindow = lazy(() => import("./features/workspace/PanelWindow").then((m) => ({ default: m.PanelWindow })));

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    {panelSession ? (
      <Suspense fallback={null}>
        <PanelWindow sessionId={panelSession} />
      </Suspense>
    ) : (
      <App />
    )}
  </React.StrictMode>,
);

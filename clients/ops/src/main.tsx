import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "@skywin/shared/src/tokens.css";
import "@skywin/shared/src/components.css";
import "./ops.css";
import { App } from "./App";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);

import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { loadApi } from "./api";
import { App } from "./App";
import { ApiContext } from "./lib/api-context";
import "./styles/tokens.css";
import "./styles/app.css";

// CSS turns motion off while the keyboard is driving; see tokens.css.
const root = document.documentElement;
addEventListener("keydown", () => (root.dataset.input = "keyboard"), true);
addEventListener("pointerdown", () => (root.dataset.input = "pointer"), true);

const api = await loadApi();
createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <ApiContext value={api}>
      <App />
    </ApiContext>
  </StrictMode>,
);

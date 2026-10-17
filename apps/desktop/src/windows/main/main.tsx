import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "../../styles/base.css";
import { bootTheme } from "../../theme";
import { Shell } from "./Shell";

bootTheme();

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <Shell />
  </StrictMode>,
);

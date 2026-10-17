import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "../../styles/base.css";
import { bootTheme } from "../../theme";
import { Overlay } from "./Overlay";

bootTheme();

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <Overlay />
  </StrictMode>,
);

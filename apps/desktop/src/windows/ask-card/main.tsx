import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "../../styles/base.css";
import "./ask-card.css";
import { AskCard } from "./AskCard";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <AskCard />
  </StrictMode>,
);

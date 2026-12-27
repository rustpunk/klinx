import { createRoot } from "react-dom/client";
import "@fontsource-variable/geist/wght.css";
import "@fontsource-variable/geist-mono/wght.css";
import "./tokens.css";
import "./app.css";
import "./correlation.css";
import { App } from "./App";

createRoot(document.getElementById("root")!).render(<App />);

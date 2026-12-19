import { createRoot } from "react-dom/client";
import App from "./App";
import Floating from "./Floating";
import "./styles.css";

const floating = new URLSearchParams(window.location.search).has("floating");
document.documentElement.dataset.window = floating ? "floating" : "main";

createRoot(document.getElementById("root")!).render(floating ? <Floating /> : <App />);

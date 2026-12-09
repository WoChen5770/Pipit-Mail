import React from "react";
import ReactDOM from "react-dom/client";
import { App } from "./App";
import { useAppStore } from "./lib/app-state";
import { command, native } from "./lib/ipc";
import "./styles.css";

async function start() {
  if (native) {
    try {
      useAppStore.getState().setBootstrap(await command("get_bootstrap"));
    } catch (error) {
      useAppStore.getState().setError((error as Error).message);
    }
  }
  ReactDOM.createRoot(document.getElementById("root")!).render(
    <React.StrictMode><App /></React.StrictMode>,
  );
}

void start();

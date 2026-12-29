import React from "react";
import ReactDOM from "react-dom/client";
import { App } from "./App";
import { installAutoHideScrollbars } from "./lib/auto-hide-scrollbars";
import { installSmoothWheelScroll } from "./lib/smooth-wheel-scroll";
import { useAppStore } from "./lib/app-state";
import { command, native } from "./lib/ipc";
import type { Bootstrap } from "./lib/types";
import "./styles.css";

declare global {
  interface Window {
    __PIPIT_INITIAL_BOOTSTRAP__?: Bootstrap;
    __PIPIT_MACOS_TITLE_BAR__?: boolean;
  }
}

async function start() {
  installAutoHideScrollbars(document);
  installSmoothWheelScroll(document);
  if (native) {
    const injected = window.__PIPIT_INITIAL_BOOTSTRAP__;
    if (injected) {
      delete window.__PIPIT_INITIAL_BOOTSTRAP__;
      useAppStore.getState().setBootstrap(injected);
    } else {
      try {
        useAppStore.getState().setBootstrap(await command("get_bootstrap"));
      } catch (error) {
        useAppStore.getState().setError((error as Error).message);
      }
    }
  }
  ReactDOM.createRoot(document.getElementById("root")!).render(
    <React.StrictMode><App /></React.StrictMode>,
  );
}

void start();

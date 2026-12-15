import { render } from "preact";
import { useEffect, useState } from "preact/hooks";
import { invoke } from "@tauri-apps/api/core";
import { useSettings } from "../theme";
import "../theme.css";
import "./newtab.css";

function greeting(hour: number) {
  if (hour >= 5 && hour < 12) return "Good morning";
  if (hour >= 12 && hour < 18) return "Good afternoon";
  return "Good evening";
}

function useNow() {
  const [now, setNow] = useState(() => new Date());
  useEffect(() => {
    const timer = setInterval(() => setNow(new Date()), 1000);
    return () => clearInterval(timer);
  }, []);
  return now;
}

function NewTab() {
  useSettings();
  const now = useNow();
  const [text, setText] = useState("");

  const submit = (e: Event) => {
    e.preventDefault();
    if (text.trim()) invoke("navigate", { input: text }).catch(console.error);
  };

  return (
    <main class="newtab">
      <div class="clock">{now.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}</div>
      <div class="greeting">{greeting(now.getHours())}</div>
      <form class="search" onSubmit={submit}>
        <input
          type="text"
          autofocus
          placeholder="Search or enter address"
          spellcheck={false}
          value={text}
          onInput={(e) => setText(e.currentTarget.value)}
        />
      </form>
    </main>
  );
}

render(<NewTab />, document.getElementById("root")!);

import { render } from "preact";
import { useSettings } from "../theme";
import "../theme.css";
import "./newtab.css";

function NewTab() {
  useSettings();
  return null;
}

render(<NewTab />, document.getElementById("root")!);

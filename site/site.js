// Copy buttons and the visitor's system. The page works without this file:
// the commands are plain text and the system tabs are radio buttons.
if (/Win/.test(navigator.platform)) for (const os of document.querySelectorAll("[data-os=win]")) os.checked = true;

const status = document.getElementById("copy-status");
for (const button of document.querySelectorAll("[data-copy]")) {
  if (!navigator.clipboard) break;
  button.hidden = false;
  const label = button.querySelector(".label") || button;
  const idle = label.textContent;
  let timer;
  button.addEventListener("click", async () => {
    const code = document.getElementById(button.dataset.copy);
    // The prompt ($ or >) is shown, not copied.
    const command = [...code.childNodes].filter((node) => !node.classList?.contains("pr")).map((node) => node.textContent).join("").trim();
    clearTimeout(timer);
    try {
      await navigator.clipboard.writeText(command);
      label.textContent = "Copied";
      button.classList.add("done");
      if (status) status.textContent = "Command copied to the clipboard";
    } catch {
      getSelection().selectAllChildren(code);
      label.textContent = "Selected";
      if (status) status.textContent = "Command selected: press Ctrl+C or Cmd+C";
    }
    timer = setTimeout(() => { label.textContent = idle; button.classList.remove("done"); if (status) status.textContent = ""; }, 2000);
  });
}

// The homepage's install command.
// The page works without this file. It adds copying and picks the visitor's system.
if (/Win/.test(navigator.platform)) document.getElementById("os-win").checked = true;

const status = document.querySelector(".get [role=status]");
for (const button of document.querySelectorAll(".copy")) {
  if (!navigator.clipboard) break;
  button.hidden = false;
  button.addEventListener("click", async () => {
    const code = button.previousElementSibling;
    try {
      await navigator.clipboard.writeText(code.textContent);
      button.textContent = "Copied";
      status.textContent = "Command copied";
    } catch {
      getSelection().selectAllChildren(code);
      button.textContent = "Selected";
      status.textContent = "Command selected";
    }
    setTimeout(() => { button.textContent = "Copy"; status.textContent = ""; }, 2000);
  });
}

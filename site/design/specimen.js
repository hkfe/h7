// The specimen page only: adds a Copy button to each `.cmd[data-copy]`.
// Without JavaScript there is no button, and the command can still be
// selected and copied by hand.
(function () {
  var status = document.getElementById("copy-status");
  [].slice.call(document.querySelectorAll(".cmd[data-copy]")).forEach(function (cmd) {
    var text = cmd.getAttribute("data-copy");
    var b = document.createElement("button");
    b.type = "button";
    b.className = "button copy";
    b.textContent = "Copy";
    b.setAttribute("aria-label", "Copy the command");
    b.addEventListener("click", function () {
      function said(msg, label) {
        b.textContent = label;
        if (status) status.textContent = msg;
        setTimeout(function () { b.textContent = "Copy"; if (status) status.textContent = ""; }, 2500);
      }
      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(text).then(function () { said("Copied to the clipboard", "Copied"); },
          function () { said("Select the command and copy it", "Copy"); });
      } else said("Select the command and copy it", "Copy");
    });
    cmd.appendChild(b);
  });
})();

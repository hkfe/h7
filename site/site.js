// h7.adam.lol's landing page script: the copy buttons on the install commands.
// The page works without it; the buttons stay hidden until it runs.
(function () {
  "use strict";

  var status = document.querySelector(".install .status");
  if (!navigator.clipboard || !navigator.clipboard.writeText) return;

  var buttons = document.querySelectorAll("button.copy[data-copy]");
  Array.prototype.forEach.call(buttons, function (button) {
    button.hidden = false;
    button.addEventListener("click", function () {
      navigator.clipboard.writeText(button.getAttribute("data-copy")).then(
        function () {
          button.textContent = "Copied";
          if (status) status.textContent = "Copied the command. Paste it into a terminal.";
          setTimeout(function () {
            button.textContent = "Copy";
            if (status) status.textContent = "";
          }, 2000);
        },
        function () {
          if (status) status.textContent = "Could not copy. Select the command and copy it.";
        }
      );
    });
  });
})();

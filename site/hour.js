// Sets the time-of-day phase that picks the accent colour, as the H7
// window and screensaver do: night, dawn, day, dusk. Without JavaScript the
// page uses the day accent.
(function () {
    var h = new Date().getHours();
    var phase = h >= 21 || h < 5 ? "night" : h < 8 ? "dawn" : h < 17 ? "day" : "dusk";
    document.documentElement.setAttribute("data-phase", phase);
})();

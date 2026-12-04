// rM Drive logo animation for web pages: the tablet drops in, its plug
// disappears behind the line, and the moment it clicks in "Drive" slides
// out next to "rM".  Plays once, then stays as the finished logo.
//
//   <div class="rmdrive-logo" style="width:240px"></div>
//   <script src="brand/logo-animation.js" defer></script>
//
// The text uses the page's colour (currentColor) and "Source Serif 4".
// With "reduce motion" switched on, the finished logo is shown at once.
// Click the logo to play it again.
(() => {
  const NS = "http://www.w3.org/2000/svg";
  const markup = `
<defs><linearGradient id="rmd-m" x1="0" x2="1"><stop offset="0" stop-color="#9a9996"/><stop offset=".35" stop-color="#f6f5f4"/><stop offset=".7" stop-color="#deddda"/><stop offset="1" stop-color="#9a9996"/></linearGradient>
<clipPath id="rmd-cl"><rect x="-20" y="-60" width="170" height="168"/></clipPath></defs>
<g class="all">
<g transform="translate(38.7,22) scale(.95)">
<g clip-path="url(#rmd-cl)"><g class="logo">
<rect x="42" y="100" width="28" height="16" rx="2" fill="url(#rmd-m)"/><rect x="47" y="107" width="6" height="4.5" rx=".8" fill="#3d3846"/><rect x="59" y="107" width="6" height="4.5" rx=".8" fill="#3d3846"/>
<rect x="20" y="10" width="72" height="96" rx="9" fill="#9a9996"/><rect x="20" y="10" width="72" height="94" rx="9" fill="#deddda"/><rect x="26" y="16" width="60" height="76" rx="3" fill="#fbfaf9"/>
<g transform="translate(56,46) scale(.72) translate(-57,-58)"><path class="hw" d="M35 57c5-10 9-12 11-6s-3 14 2 14 7-16 13-16-1 16 5 16 6-10 9-12" fill="none" stroke="#241f31" stroke-width="6" stroke-linecap="round" stroke-linejoin="round"/></g>
<path class="ul" d="M40 72h32" stroke="#3584e4" stroke-width="4.5" stroke-linecap="round"/>
<rect x="99" y="20" width="10" height="78" rx="5" fill="#77767b"/><rect x="99" y="20" width="10" height="74" rx="5" fill="#deddda"/><rect x="99" y="20" width="10" height="16" rx="5" fill="#9a9996"/>
</g></g>
<rect x="10" y="108" width="104" height="1.6" rx=".8" fill="currentColor" opacity=".3"/>
</g>
<text class="rm" y="172" font-size="38">rM</text>
<clipPath id="rmd-wipe"><rect class="wr" x="0" y="0" width="200" height="200"/></clipPath>
<g clip-path="url(#rmd-wipe)"><text class="drive" y="172" font-size="38">Drive</text></g>
</g>`;
  const c = (x) => Math.max(0, Math.min(1, x));
  const eo = (x) => 1 - Math.pow(1 - x, 3);
  const T0 = 0.3, T1 = 1.1, END = 3.0;

  function mount(el, n) {
    const svg = document.createElementNS(NS, "svg");
    svg.setAttribute("viewBox", "0 0 200 200");
    svg.setAttribute("role", "img");
    svg.setAttribute("aria-label", "rM Drive");
    svg.style.cssText = "display:block;width:100%;height:auto;cursor:pointer;font-family:'Source Serif 4',Georgia,serif;font-weight:600";
    svg.innerHTML = markup.replace(/rmd-/g, `rmd${n}-`);
    el.replaceChildren(svg);
    const q = (s) => svg.querySelector(s);
    const logo = q(".logo"), hw = q(".hw"), ul = q(".ul"), rm = q(".rm"), drive = q(".drive"), wr = q(".wr"), all = q(".all");
    rm.setAttribute("fill", "currentColor");
    drive.setAttribute("fill", "currentColor");
    const L = hw.getTotalLength();
    hw.style.strokeDasharray = L;
    ul.style.strokeDasharray = 32;
    let wR, rm0, rm1;
    const measure = () => {
      wR = rm.getComputedTextLength();
      const wD = drive.getComputedTextLength(), gap = 10;
      rm0 = 100 - wR / 2;
      rm1 = 100 - (wR + gap + wD) / 2;
      rm.setAttribute("x", 0);
      drive.setAttribute("x", rm1 + wR + gap);
    };
    const frame = (t) => {
      const k = Math.pow(c((t - T0) / (T1 - T0)), 3);
      let s = 0;
      if (t > T1 && t < T1 + 0.22) { const p = (t - T1) / 0.22; s = 1.2 * Math.sin(p * Math.PI) * (1 - p); }
      logo.setAttribute("transform", `translate(0,${-15 + 17 * k + s})`);
      let j = 0;
      if (t > T1 && t < T1 + 0.18) j = 1.5 * Math.sin(((t - T1) / 0.18) * Math.PI);
      const m = eo(c((t - T1) / 0.45)), x = rm0 + (rm1 - rm0) * m;
      rm.setAttribute("transform", `translate(${x + j * 0.6},${j})`);
      wr.setAttribute("x", x + wR + 2);
      drive.setAttribute("opacity", m);
      drive.setAttribute("transform", `translate(${-30 * (1 - m)},0)`);
      hw.style.strokeDashoffset = L * (1 - eo(c((t - T1 - 0.15) / 1.0)));
      ul.style.strokeDashoffset = 32 * (1 - eo(c((t - 2.3) / 0.4)));
      all.style.opacity = c(t / T0);
    };
    const play = () => {
      measure();
      if (matchMedia("(prefers-reduced-motion: reduce)").matches) return frame(END);
      const start = performance.now();
      const step = (now) => {
        const t = (now - start) / 1000;
        frame(Math.min(t, END));
        if (t < END) requestAnimationFrame(step);
      };
      requestAnimationFrame(step);
    };
    measure();
    frame(0);
    (document.fonts ? document.fonts.ready : Promise.resolve()).then(play);
    svg.addEventListener("click", play);
  }

  const run = () => document.querySelectorAll(".rmdrive-logo").forEach(mount);
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", run);
  else run();
})();

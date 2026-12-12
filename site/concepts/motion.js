(() => {
  const $ = selector => document.querySelector(selector);
  const reduced = matchMedia("(prefers-reduced-motion: reduce)");
  const design = document.body.dataset.design;
  const mainSite = ["sunset", "night", "console"].includes(design);
  const separateNotice = design !== "night" && design !== "console";
  const stage = $(".pulse, .desktop, header.hero");
  const hud = stage.querySelector(".hud");
  const toggle = hud.querySelector(".hud-title button");
  const jobs = document.getElementById(toggle.getAttribute("aria-controls"));
  const clocks = jobs.querySelectorAll("[data-time], [data-seconds]");
  const modes = [...document.querySelectorAll("[data-mode]")];
  const playback = $(".motion-toggle");
  const mini = new URLSearchParams(location.search).has("thumbnail");
  const base = mainSite ? "assets/" : "../../assets/";
  const status = $("#run-status");
  const first = $("#task");
  const other = $("#other-task");
  const initial = other.textContent;
  const scenes = [
    {mode:"running", label:"2 agents working", task:"Running Rust tests", other:initial, seconds:5},
    {mode:"waiting", label:"1 waiting on you", task:"Needs input", other:"Reviewing changes", seconds:4},
    {mode:"done", label:"1 run finished", task:"Tests finished", other:"Writing tests", seconds:4}
  ];
  let index = 0;
  let elapsed = 0;
  let playing = !reduced.matches;
  let inView = false;
  let last = 0;
  let timer;
  const note = document.createElement("div");
  note.className = "agent-notice";
  note.hidden = true;
  note.innerHTML = '<img src="' + base + 'discodex-64.png" alt=""><div><strong></strong><span></span></div>';
  note.setAttribute("aria-hidden", "true");
  hud.after(note);
  const energy = document.createElement("span");
  energy.className = "levels";
  energy.setAttribute("aria-hidden", "true");
  energy.innerHTML = "<i></i>".repeat(5);
  status.before(energy);

  function enter(element, frames, duration = 400) {
    if (reduced.matches) return;
    element.animate(frames, {duration, easing:"cubic-bezier(.2,.78,.21,1)"});
  }
  function setOpen(open) {
    toggle.setAttribute("aria-expanded", String(open));
    jobs.hidden = !open;
    if (open) enter(jobs, [{transform:"translateY(-8px)", opacity:0}, {transform:"none",opacity:1}]);
    note.hidden = !open || index === 0 || !separateNotice;
  }
  toggle.onclick = () => {
    setOpen(jobs.hidden);
    if (jobs.hidden) pause();
  };

  function render(next) {
    index = next;
    elapsed = 0;
    const scene = scenes[index];
    const {mode} = scene;
    (mainSite ? stage : $("#live")).dataset.state = mode;
    document.body.dataset.phase = mode;
    status.textContent = scene.label;
    first.textContent = scene.task;
    other.textContent = scene.other;
    for (const button of modes) button.setAttribute("aria-pressed", String(button.dataset.mode === mode));
    const name = mainSite ? "T3 Code" : "Codex";
    const project = mainSite ? "discodex" : "atlas-api";
    note.querySelector("strong").textContent = mode === "waiting" ? name + " needs your approval" : name + " finished";
    note.querySelector("span").textContent = project + (mode === "waiting" ? " · Review in your editor" : " · 3m 12s · 3/3 steps");
    note.hidden = jobs.hidden || index === 0 || !separateNotice;
    if (!note.hidden) {
      enter(note, [{opacity:0, transform:"translateY(22px) scale(.92)"}, {opacity:1,transform:"none"}], 590);
    }
    enter(status, [{opacity:.1,transform:"translateY(5px)"}, {opacity:1,transform:"none"}]);
    if (["alpine","night"].includes(design) && playing) {
      enter(hud, [
        {translate:"0 0"}, {translate:"0 -80%",offset:.28},
        {translate:"0 3%",offset:.75}, {translate:"0 0"}
      ], 930);
    } else {
      enter(hud, [{scale:".982"}, {scale:"1.009",offset:.58}, {scale:"1"}], 500);
    }
    enter(jobs.firstElementChild, [{backgroundColor:"var(--tone-soft)"}, {backgroundColor:"transparent"}], 1200);
    draw();
  }

  function draw() {
    const seconds = elapsed / 1000;
    stage.style.setProperty("--played", Math.min(1, seconds / scenes[index].seconds));
    clocks.forEach((clock, i) => {
      const start = Number(clock.dataset.time || clock.dataset.seconds);
      const offset = index === 0 ? 0 : index === 1 ? 5 : 9;
      const total = start + offset + (index === 2 && !i ? 0 : Math.floor(seconds));
      const value = Math.floor(total / 60) + "m " + String(total % 60).padStart(2, "0") + "s";
      if (clock.textContent !== value) clock.textContent = value;
    });
  }
  function sync() {
    clearInterval(timer);
    const active = playing && inView && !document.hidden && !document.querySelector(".product-tour[open]");
    document.body.classList.toggle("motion-stopped", !active);
    playback.setAttribute("aria-label", playing ? "Pause animation" : "Play animation");
    playback.title = playback.getAttribute("aria-label");
    playback.classList.toggle("paused", !playing);
    stage.dispatchEvent(new Event("playstate"));
    if (!active) return;
    last = performance.now();
    timer = setInterval(() => {
      const now = performance.now();
      elapsed += now - last;
      last = now;
      if (elapsed >= scenes[index].seconds * 1000) render((index + 1) % scenes.length);
      else draw();
    }, mini ? 125 : 50);
  }
  function pause() {
    playing = false;
    sync();
  }
  playback.onclick = () => {
    playing = !playing;
    if (playing && jobs.hidden) setOpen(true);
    sync();
  };
  modes.forEach((button, i) => button.onclick = () => {
    pause();
    if (jobs.hidden) setOpen(true);
    render(i);
  });
  reduced.onchange = () => {
    playing = !reduced.matches;
    sync();
  };
  document.addEventListener("visibilitychange", sync);
  document.addEventListener("tourchange", sync);
  new IntersectionObserver(([entry]) => {
    inView = entry.isIntersecting;
    sync();
  }).observe(stage);
  draw();
  sync();

  if (mini) {
    document.documentElement.classList.add("thumbnail");
    return;
  }
  const reveals = new IntersectionObserver(entries => {
    for (const entry of entries) {
      if (!entry.isIntersecting) continue;
      reveals.unobserve(entry.target);
      if (entry.target.matches(".benefits article")) entry.target.classList.add("illustrate");
      enter(entry.target, [{opacity:0,transform:"translateY(28px)"},{opacity:1,transform:"none"}], 670);
    }
  }, {rootMargin:"0px 0px 30px"});
  for (const el of document.querySelectorAll(".section h2, .benefits article, .tools-strip span, .finder, .answers, .captures, .shot, .stage, .extras")) {
    if (design === "console" && el.matches(".stage, .captures")) continue;
    reveals.observe(el);
  }
  for (const button of document.querySelectorAll("[data-view]")) {
    button.addEventListener("click", () => {
      const image = $(".shot img, #full-size img");
      image.decode().then(() => enter(image, [
        {clipPath:"inset(0 0 90% 0)", opacity:.4}, {clipPath:"inset(0)",opacity:1}
      ], 480)).catch(() => {});
    });
  }
})();

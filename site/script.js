(() => {
  "use strict";

  const $ = selector => document.querySelector(selector);
  const menu = $(".menu");
  const menuOpen = () => menu.getAttribute("aria-expanded") === "true";
  const closeMenu = () => menu.setAttribute("aria-expanded", "false");
  menu.addEventListener("click", () => {
    menu.setAttribute("aria-expanded", String(!menuOpen()));
    if (menuOpen()) $("#links a").focus();
  });
  document.addEventListener("click", event => {
    if (!menu.contains(event.target)) closeMenu();
  });
  document.addEventListener("focusin", event => {
    if (!event.target.closest("nav")) closeMenu();
  });
  document.addEventListener("keydown", event => {
    if (event.key === "Escape" && menuOpen()) {
      closeMenu();
      menu.focus();
    }
    if (event.key === "/" && !event.ctrlKey && !event.metaKey && !event.altKey &&
        !event.target.closest("input,textarea,[contenteditable]")) {
      event.preventDefault();
      $("#search").focus();
    }
  });

  // Sample activity only. The web preview doesn't connect to the desktop app.
  const examples = {
    "codex": ["OpenAI Codex", "Discodex", "Rust", "presence.rs", "Running Rust tests"],
    "claude-code": ["Claude Code", "Orbit", "TypeScript", "app.tsx", "Editing files"],
    "cursor": ["Cursor", "Pines", "Python", "server.py", "Reviewing changes"],
    "gemini-cli": ["Gemini CLI", "Solstice", "Go", "main.go", "Reading project files"],
    "deepseek-harness": ["DeepSeek Harness", "Relay", "Rust", "lib.rs", "Planning changes"]
  };
  function selectOne(selector, action) {
    const choices = document.querySelectorAll(selector);
    choices.forEach(button => button.addEventListener("click", () => {
      choices.forEach(choice => choice.setAttribute("aria-pressed", String(button === choice)));
      action(button);
    }));
  }

  const updates = {
    progress: $("#preview-note").textContent,
    waiting: "When an agent needs approval, the top bar can pop down automatically. Return to your coding tool to respond.",
    done: "The top bar can also show finished runs. Turn off automatic popups to get Windows completion notifications instead. The default minimum run time is 30 seconds."
  };
  function showUpdate(button) {
    const id = button.dataset.preview;
    document.querySelectorAll(".demo-view").forEach(view => {
      view.hidden = view.id !== id;
    });
    $("#preview-note").textContent = updates[id];
  }
  selectOne("[data-preview]", showUpdate);
  $(".hud-title a").addEventListener("click", () => {
    const phase = document.body.dataset.phase;
    const preview = phase === "waiting" || phase === "done" ? phase : "progress";
    document.querySelector('[data-preview="' + preview + '"]').click();
  });

  const gallery = $(".captures");
  const screenshot = $("#full-size img");
  const descriptions = {
    "wb-overview": screenshot.alt,
    "wb-live": "Three active agents, including a run awaiting approval, with task checklists and recent completions",
    "wb-projects": "Project costs, tokens and cache hit rates across four sample repositories",
    "wb-sessions": "Session history grouped by tool, model and project",
    "wb-budgets": "Daily, weekly and monthly spending limits with a 30-day forecast",
    "top-bar": "Top-edge popup showing two T3 Code agents with their tasks and elapsed time",
    "usage-dashboard-compact": "Compact Windows tray popup with provider shares, tokens and cost estimates",
    "usage-dashboard-wide": "Wide tray dashboard with activity chart, token mix and model details"
  };
  selectOne("[data-view]", button => {
    const view = button.dataset.view;
    gallery.hidden = view === "demo";
    $("#usageLayout").hidden = !gallery.hidden;
    if (gallery.hidden) return;
    const path = "assets/screenshots/" + view + ".png";
    screenshot.src = path;
    screenshot.alt = descriptions[view];
    gallery.classList.toggle("popup", !view.startsWith("wb-"));
    gallery.querySelectorAll("a").forEach(link => { link.href = path; });
    $("figcaption span").textContent = button.textContent + " · Windows screenshot";
  });

  function renderPresence() {
    const slug = $(".switcher [aria-pressed=true]").dataset.tool;
    const [name, project, language, file, phase] = examples[slug];
    $("#tool").src = "assets/logos/" + slug + ".png";
    $("#toolName").textContent = name;
    $("#project").textContent = $("#details").checked
      ? [project, language, file].join(" · ") : language;
    $("#phase").textContent = phase;
  }
  selectOne("[data-tool]", renderPresence);
  $("#details").addEventListener("change", renderPresence);
  renderPresence();

  const start = Date.now();
  const timers = document.querySelectorAll("#time");
  function updateTimers() {
    const elapsed = Math.floor((Date.now() - start) / 1000);
    for (const timer of timers) {
      const seconds = elapsed + Number(timer.dataset.seconds || 42 * 60 + 18);
      const m = Math.floor(seconds / 60);
      const s = String(seconds % 60).padStart(2, "0");
      timer.textContent = timer.id === "time" ? m + ":" + s : m + "m " + s + "s";
    }
  }
  let interval = setInterval(updateTimers, 1000);
  document.addEventListener("visibilitychange", () => {
    clearInterval(interval);
    if (!document.hidden) {
      updateTimers();
      interval = setInterval(updateTimers, 1000);
    }
  });

  const search = $("#search");
  const items = document.querySelectorAll("#list li");
  function applyFilters() {
    const kind = $(".filters [aria-pressed=true]").dataset.filter;
    const query = search.value.trim().toLowerCase();
    let visible = 0;
    for (const item of items) {
      const match = kind === "all" || item.dataset.kind.split(" ").includes(kind);
      const name = item.querySelector("div").firstChild.textContent;
      item.hidden = !match || !name.toLowerCase().includes(query);
      if (!item.hidden) visible++;
    }
    $("#total").textContent = visible + (visible === 1 ? " provider" : " providers");
    $("#empty").hidden = visible > 0;
    $("#list").scrollTop = 0;
  }
  selectOne("[data-filter]", applyFilters);
  search.addEventListener("input", applyFilters);
  $("#empty button").addEventListener("click", () => {
    search.value = "";
    $(".filters button").click();
    search.focus();
  });
  applyFilters();

  $("#copy").addEventListener("click", async () => {
    const code = $(".build pre");
    const label = $("#copy span");
    try {
      await navigator.clipboard.writeText(code.textContent);
      label.textContent = "Copied!";
    } catch {
      const range = document.createRange();
      range.selectNodeContents(code);
      const selection = window.getSelection();
      selection.removeAllRanges();
      selection.addRange(range);
      label.textContent = "Text selected";
    }
    setTimeout(() => { label.textContent = "Copy"; }, 2200);
  });
  $("#year").textContent = new Date().getFullYear();

  // The ambient loop is synthesized once, only after a user gesture.
  const sound = $(".sound");
  if (!window.AudioContext) return;
  sound.hidden = false;
  let audio;
  let volume;
  let level = 60;
  let suspend;
  function makeLoop() {
    audio = new AudioContext();
    volume = audio.createGain();
    volume.gain.value = 0;
    volume.connect(audio.destination);
    const loop = audio.createBuffer(1, audio.sampleRate * 32, audio.sampleRate);
    const samples = loop.getChannelData(0);
    function note(midi, at, duration, strength) {
      const frequency = 440 * 2 ** ((midi - 69) / 12);
      for (let i = 0; i < duration * audio.sampleRate; i++) {
        const t = i / audio.sampleRate;
        const phase = 2 * Math.PI * frequency * t;
        const envelope = Math.min(t * 8, 1) * (1 - t / duration) ** 2;
        const index = (Math.round(at * audio.sampleRate) + i) % samples.length;
        samples[index] += strength * envelope * (Math.sin(phase) + .12 * Math.sin(3 * phase));
      }
    }
    const chords = [[41, 53, 57, 60, 64], [48, 55, 59, 62, 64],
                    [45, 52, 55, 60, 64], [43, 50, 57, 59, 62]];
    for (let bar = 0; bar < 8; bar++) {
      const chord = chords[bar % 4];
      chord.forEach((pitch, i) => note(pitch, bar * 4 + i * .06, 7, .055));
      const melody = bar < 4 ? [3, 4, 2, 1] : [4, 2, 3, 2];
      melody.forEach((k, i) => {
        const at = bar * 4 + [0, .75, 1.5, 3][i];
        note(chord[k] + 12, at, 3, .065);
        note(chord[k] + 12, at + .375, 2, .018);
      });
    }
    const source = audio.createBufferSource();
    source.buffer = loop;
    source.loop = true;
    source.connect(volume);
    source.start();
  }
  function setSound(on) {
    clearTimeout(suspend);
    if (on) {
      if (!audio) makeLoop();
      audio.resume();
    }
    if (audio) volume.gain.setTargetAtTime(on ? level * .008 : 0, audio.currentTime, .08);
    if (!on) suspend = setTimeout(() => audio.suspend(), 450);
    sound.setAttribute("aria-pressed", String(on));
    const dial = document.body.dataset.design === "console";
    $(".sound-label").textContent = on ? (dial ? level + "%" : "Sound on") : "Sound off";
    if (dial) {
      sound.style.setProperty("--dial", (-115 + level * 2.4) + "deg");
      sound.setAttribute("aria-label", "Ambient music, " + (on ? level + " percent" : "off") + ". Drag or use arrow keys to adjust volume.");
    }
  }
  const enabled = () => sound.getAttribute("aria-pressed") === "true";
  let dragging = false;
  sound.addEventListener("click", event => {
    if (!dragging || !event.detail) setSound(!enabled());
    dragging = false;
  });
  if (document.body.dataset.design === "console") {
    sound.title = "Click to toggle music. Drag or use arrow keys to change volume.";
    sound.setAttribute("aria-label", sound.title);
    function adjust(percent) {
      const value = Math.max(0, Math.min(100, Math.round(percent)));
      if (value === (enabled() ? level : 0)) return;
      if (value) level = value;
      setSound(value > 0);
    }
    let start;
    sound.addEventListener("pointerdown", event => {
      if (!event.isPrimary || event.button !== 0) return;
      dragging = false;
      start = {x:event.clientX, y:event.clientY, level:enabled() ? level : 0};
      sound.setPointerCapture(event.pointerId);
    });
    sound.addEventListener("pointermove", event => {
      if (!start || !sound.hasPointerCapture(event.pointerId)) return;
      const delta = event.clientX - start.x + start.y - event.clientY;
      if (!dragging && Math.abs(delta) < 5) return;
      dragging = true;
      adjust(start.level + delta);
    });
    sound.addEventListener("lostpointercapture", () => { start = null });
    sound.addEventListener("keydown", event => {
      const step = {ArrowUp:5,ArrowRight:5,ArrowLeft:-5,ArrowDown:-5}[event.key];
      if (!step) return;
      event.preventDefault();
      adjust((enabled() ? level : 0) + step);
    });
  }
  document.addEventListener("visibilitychange", () => {
    if (document.hidden && audio) setSound(false);
  });
})();

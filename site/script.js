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
  const page = [1971, 1421];
  // name: [width, height, description, caption]
  const views = {
    "live": [...page, screenshot.alt, "every agent gets a pet at its own desk"],
    "usage": [...page, "Usage page: the cost of the last 7 days, stacked blocks per day for five agents, and totals for tokens, requests and agent time", "what each agent cost, day by day"],
    "money": [...page, "Money flow from agents through models to projects, with cache savings and the weekly budget", "from agent, to model, to project"],
    "records": [...page, "Busiest hours by weekday, a 31-day streak and records such as the biggest day", "your busiest hours, streak and biggest days"],
    "projects": [...page, "Projects drawn as a city, each tower a project and each floor money spent", "your biggest projects, built as a city"],
    "discord": [...page, "Discord page: switches for project and file names beside a preview of the profile card", "see exactly what gets through"],
    "settings": [...page, "Settings page with fifteen pet companions and the day's interruptions", "pick a pet and choose what interrupts you"],
    "top-bar": [693, 684, "Top-edge popup listing four working agents and one waiting for approval", "hover at the top of your screen"],
    "tray": [935, 1309, "Tray popup showing the Usage page in a narrow window", "the same pages in a small popup"]
  };
  selectOne("[data-view]", button => {
    const name = button.dataset.view;
    const [width, height, alt, caption] = views[name];
    const path = "assets/screenshots/" + name + ".png";
    Object.assign(screenshot, {src: path, alt, width, height});
    gallery.classList.toggle("popup", width !== page[0]);
    gallery.querySelectorAll("a").forEach(link => { link.href = path; });
    $("figcaption span").textContent = button.textContent + " · " + caption;
  });
  $("#usage").addEventListener("pointerenter", () => {
    for (const name of Object.keys(views)) new Image().src = "assets/screenshots/" + name + ".png";
  }, {once: true});

  // The tabs inside a window screenshot work like the app's own.
  const tabs = [["live", 88, 190], ["usage", 198, 300], ["projects", 308, 430],
                ["discord", 438, 556], ["settings", 562, 690]];
  const fullSize = $("#full-size");
  const glow = $(".tab-glow");
  function tabAt(event) {
    if (gallery.classList.contains("popup")) return;
    const box = screenshot.getBoundingClientRect();
    const scale = page[0] / box.width;
    const x = (event.clientX - box.left) * scale;
    const y = (event.clientY - box.top) * scale;
    return y >= 0 && y < 84 ? tabs.find(([, from, to]) => x >= from && x < to) : undefined;
  }
  fullSize.addEventListener("pointermove", event => {
    const tab = tabAt(event);
    fullSize.classList.toggle("on-tab", Boolean(tab));
    if (!tab) return;
    glow.style.left = tab[1] / page[0] * 100 + "%";
    glow.style.width = (tab[2] - tab[1]) / page[0] * 100 + "%";
  });
  fullSize.addEventListener("pointerleave", () => fullSize.classList.remove("on-tab"));
  fullSize.addEventListener("click", event => {
    const tab = tabAt(event);
    if (!tab) return;
    event.preventDefault();
    $('[data-view="' + tab[0] + '"]').click();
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

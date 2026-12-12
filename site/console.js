(() => {
  if (document.body.dataset.design !== "console") return;
  const deck = document.querySelector(".instrument");
  const hero = document.querySelector("header.hero");
  const mini = new URLSearchParams(location.search).has("thumbnail");
  const reduced = matchMedia("(prefers-reduced-motion:reduce)");
  for (const choice of deck.querySelectorAll("[data-shell]")) {
    choice.onclick = () => {
      deck.dataset.finish = choice.dataset.shell;
      document.querySelector("main").dataset.finish = choice.dataset.shell;
      for (const button of deck.querySelectorAll("[data-shell]")) {
        button.setAttribute("aria-pressed", String(button === choice));
      }
    };
  }

  const ctx = deck.querySelector(".crt canvas").getContext("2d");
  if (!ctx) return;
  let look = 0, lift = 0, frame = 0, loop;
  const dark = "#191819";
  const orange = "#ff753a";
  const cream = "#fff4d7";
  function block(color,x,y,w,h) {
    ctx.fillStyle = color;
    ctx.fillRect(x,y,w,h);
  }
  function paint() {
    const phase = document.body.dataset.phase;
    const waiting = phase === "waiting";
    const done = phase === "done";
    const glow = waiting ? "#ffce5b" : done ? "#96ffd4" : orange;
    ctx.clearRect(0,0,60,68);
    // Asymmetric star field, drawn on the same grid as the sprite.
    for (let i=0;i<37;i++) {
      block(i%4 ? "#4b423a" : "#90624c", (i*23+3)%57, (i*i*3+12)%52+3,1,1);
    }
    for (const [x,y] of [[6,23],[42,7],[51,35]]) {
      const size = (frame+x)%22 < 8 ? 2 : 1;
      block(glow,x-size,y,2*size+1,1);
      block(glow,x,y-size,1,2*size+1);
    }
    // Tail, hind legs and white paws.
    const flick = Math.round(Math.sin(frame*.34)*3);
    block(orange,34,49,13,5);
    block(orange,43,46,7,6);
    block(orange,47,43+flick,5,7-flick);
    block(cream,47,39+flick,5,5);
    block(orange,17,34,21,19);
    block(orange,34,42,6,11);
    block(orange,15,44,4,9);
    block(cream,21,41,9,11);
    block(cream,14,51,10,4);
    block(cream,27,51,11,4);
    block(dark,24,50,2,5);
    const bob = (frame%26<12 ? 0 : 1) - (done ? Math.round(Math.abs(Math.sin(frame*.3))*4) : 0);
    ctx.save();
    ctx.translate(look, bob+lift);
    for (let n=0;n<5;n++) {
      block(orange,11,14+n*2,3+n*2,3);
      block(orange,37-n*2,14+n*2,3+n*2,3);
    }
    block(orange,11,22,29,16);
    block(orange,9,27,33,9);
    block(orange,14,38,23,2);
    block("#ffb68a",13,18,2,5);
    block("#ffb68a",36,18,2,5);
    for (let i=0;i<3;i++) block("#c94217",21+i*4,22,2,i===1?5:3);
    block(cream,13,30,25,7);
    block(cream,17,34,17,6);
    for (const x of [17,31]) {
      if (done) {
        block(dark,x-1,30,5,2);
        block(dark,x,29,3,1);
      } else {
        const blink = frame%39>=37;
        block(dark,x,blink?31:28,3,blink?1:5);
      }
    }
    block(dark,24,33,3,2);
    block(dark,22,35,2,1);
    block(dark,27,35,2,1);
    if (waiting) {
      block(glow,46,10,3,8);
      block(glow,46,20,3,3);
    }
    ctx.restore();
    for(let i=0;i<24;i++) {
      const wave = Math.sin(i*.72+frame*.45) + Math.cos(i*.51-frame*.28);
      const h = done ? 1 : waiting ? (i%8===3 ? 4 : 1) : Math.round(1+Math.abs(wave)*3);
      block(glow,5+2*i,63-h,1,h);
    }
  }
  function sync() {
    clearInterval(loop);
    paint();
    if (reduced.matches || document.body.classList.contains("motion-stopped")) return;
    loop = setInterval(() => {frame++;paint()},mini?155:90);
  }
  hero.addEventListener("playstate",sync);
  reduced.addEventListener("change",sync);
  hero.addEventListener("pointermove",event => {
    if (event.pointerType !== "mouse" || reduced.matches || document.body.classList.contains("motion-stopped")) return;
    const box = deck.getBoundingClientRect();
    const x = Math.max(0,Math.min(1,(event.clientX-box.x)/box.width));
    const y = Math.max(0,Math.min(1,(event.clientY-box.y)/box.height));
    look = Math.sign(x-.17)*2;
    lift = Math.sign(y-.4);
    deck.style.setProperty("--pitch", 9-6*y+"deg");
    deck.style.setProperty("--yaw", -7+6*x+"deg");
  });
  hero.addEventListener("pointerleave",() => {
    look = lift = 0;
    deck.style.removeProperty("--pitch");
    deck.style.removeProperty("--yaw");
  });
  sync();
})();

// The devices below the hero respond to first view and direct input.
(() => {
  if (document.body.dataset.design !== "console") return;
  const $ = selector => document.querySelector(selector);
  const reduced = matchMedia("(prefers-reduced-motion: reduce)");
  const keyList = $("#list");
  const readout = $("#detection");
  const message = readout.querySelector("span");
  const label = readout.querySelector("strong");
  const prompt = message.textContent;
  const meter = $(".equalizer");
  const ticket = $(".ticket");
  const stamp = $(".stamp canvas").getContext("2d");
  let pressed;

  function play(element,frames,duration,delay=0,easing="cubic-bezier(.22,.78,.24,1)") {
    if (reduced.matches) return;
    element.getAnimations().forEach(a => a.cancel());
    element.animate(frames,{duration,delay,easing,fill:"backwards"});
  }
  function keys(container) {
    const caps = container.querySelectorAll(":scope > :not([hidden])");
    for (const [i,cap] of [...caps].slice(0,15).entries()) {
      play(cap, [
        {transform:"translateY(7px)",filter:"brightness(.7)"},
        {transform:"translateY(-4px)",filter:"brightness(1.1)",offset:.64},
        {transform:"none",filter:"none"}
      ],420,i*32);
    }
  }
  function resetKeys() {
    if (pressed) pressed.setAttribute("aria-pressed","false");
    pressed = null;
    label.textContent = "Detection";
    message.textContent = prompt;
    readout.hidden = !keyList.querySelector("li:not([hidden])");
  }
  // Keep the existing static list and derive the detail from the same support
  // flags as the filters. The app can still identify sessions without focus.
  for(const item of keyList.children) {
    const name = item.querySelector("div").firstChild.textContent;
    const kinds = item.dataset.kind.split(" ");
    const button = document.createElement("button");
    button.type = "button";
    button.setAttribute("aria-controls","detection");
    button.setAttribute("aria-pressed","false");
    button.setAttribute("aria-label","View tracking details for " + name);
    button.addEventListener("click",() => {
      const clear = pressed === button;
      resetKeys();
      if (clear) return;
      pressed = button;
      pressed.setAttribute("aria-pressed","true");
      const details = [];
      if (kinds.includes("rich")) details.push("Tracks project and session activity in the background.");
      if (kinds.includes("standard")) details.push("Detects the focused window.");
      if (kinds.includes("activity")) details.push("Tracks activity, phase, and elapsed time.");
      if (kinds.includes("usage")) details.push("Reports usage.");
      label.textContent = name;
      message.textContent = details.join(" ");
      play(message,[{opacity:.1,translate:"0 4px"},{opacity:1,translate:"0 0"}],250);
    });
    item.append(button);
  }
  const updateKeys = () => { resetKeys(); keys(keyList) };
  document.querySelectorAll("[data-filter]").forEach(b => b.addEventListener("click",updateKeys));
  $("#search").addEventListener("input",resetKeys);

  for (let i=0;i<16;i++) {
    const bar = document.createElement("b");
    bar.style.height = 22 + 55*Math.abs(Math.sin(i*.48)*Math.cos(i*1.16)) + "%";
    meter.append(bar);
  }
  function tune() {
    for (const [i,bar] of [...meter.children].entries()) {
      play(bar,[{height:"12%"},{height:"96%"},{height:"17%"},{height:"80%"},{height:bar.style.height}],620,i*33);
    }
    play($(".presence .session"),[
      {filter:"blur(3px)",opacity:.15,transform:"translateY(9px)"},
      {filter:"none",opacity:1,transform:"none"}
    ],390);
  }
  document.querySelectorAll("[data-tool]").forEach(b => b.addEventListener("click",tune));
  $("#details").addEventListener("change",tune);
  document.querySelectorAll(".questions details").forEach(el=>el.addEventListener("toggle",()=>{
    if (el.open) play(el.querySelector("p"),[{opacity:0,translate:"0 -7px"},{opacity:1,translate:"none"}],350);
  }));

  // Print a single ink impression from the console cat, without its background.
  function imprint() {
    if (stamp) {
      stamp.drawImage($(".crt canvas"),0,0);
      const pixels = stamp.getImageData(0,0,60,68);
      const p = pixels.data;
      for(let i=0;i<p.length;i+=4) {
        const face = p[i] === 25 && p[i+1] === 24;
        p[i+3] = face || (p[i]>180 && p[i+1]<200) ? 255 : 0;
        p[i] = p[i+1] = p[i+2] = 36;
      }
      stamp.putImageData(pixels,0,0);
    }
  }
  imprint();
  function printSlip(replay) {
    const feed = [
      {translate:"0 -100%"},{translate:"0 -66%",offset:.32},
      {translate:"0 -66%",offset:.42},{translate:"0 -30%",offset:.65},
      {translate:"0 -30%",offset:.73},{translate:"0 0"}
    ];
    if (replay) {
      feed.forEach((frame,i) => {frame.offset = .2+.8*(frame.offset ?? (i===0 ? 0 : 1))});
      feed.unshift({translate:"0 0",offset:0},{translate:"0 -100%",offset:.19});
    }
    play(ticket,feed,replay?1550:1250,0,"steps(16,end)");
  }
  $(".reprint").onclick = () => printSlip(true);
  const animations = new Map([
    [$(".monitor-body"),() => {
      play($(".monitor-body"),[
        {transform:"perspective(950px) rotateX(14deg) rotateZ(-4deg) translateY(32px)"},
        {transform:"perspective(950px) rotateX(-2deg) rotateZ(1deg) translateY(-4px)",offset:.69},
        {transform:"none"}
      ],920);
      play($(".desktop"),[
        {clipPath:"inset(49.8% 44%)",filter:"brightness(2)"},
        {clipPath:"inset(49.5% 0%)",filter:"brightness(1.8)",offset:.27},
        {clipPath:"inset(0)",filter:"brightness(1.1)",offset:.76},
        {clipPath:"inset(-12px)",filter:"none"}
      ],760,150);
      keys($("#features .scenarios"));
    }],
    [$(".workstation"),() => {
      keys($(".gallery-nav"));
      play($(".workstation"),[
        {transform:"perspective(1300px) rotateX(9deg) scale(.94)",translate:"0 35px"},
        {transform:"none",translate:"none"}
      ],970);
    }],
    [$(".directory"),() => keys(keyList)],
    [$("#discord .stage"),tune],
    [$(".printer"),() => printSlip(false)]
  ]);
  const reveal = new IntersectionObserver(entries=>{
    for (const entry of entries) {
      if (!entry.isIntersecting) continue;
      reveal.unobserve(entry.target);
      animations.get(entry.target)();
    }
  },{rootMargin:"0px 0px -8%"});
  for(const target of animations.keys()) reveal.observe(target);
})();

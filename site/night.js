(() => {
  if (document.body.dataset.design !== "night") return;
  const reduced = matchMedia("(prefers-reduced-motion: reduce)");
  const miniature = new URLSearchParams(location.search).has("thumbnail");
  const room = document.querySelector(".studio");
  const canvas = document.querySelector("#rain");
  const ctx = canvas.getContext("2d");
  const drops = Array.from({length: miniature ? 65 : 175}, () => ({
    x: Math.random() * 1024, y: Math.random() * 800,
    speed: 125 + Math.random() * 395, alpha: .03 + Math.random() * .18
  }));
  // Keep the rain in the skyline, above the windowsill.
  const glass = new Path2D("M0 0H1024V240H760V400H700V512L640 483 516 472 382 500 285 610H0Z");
  let raf, previous, wind = 0, target = 0;
  function size() {
    const scale = miniature ? .55 : Math.min(devicePixelRatio,1.5);
    canvas.width = room.clientWidth * scale;
    canvas.height = room.clientHeight * scale;
    if (!ctx) return;
    ctx.setTransform(canvas.width/1024,0,0,canvas.height/800,0,0);
    ctx.clip(glass);
    ctx.lineWidth = 1.1;
  }
  function rain(now) {
    const elapsed = now - previous;
    if (elapsed > (miniature ? 85 : 35)) {
      const dt = Math.min(elapsed,100)/1000;
      previous = now;
      wind += (target-wind)*dt;
      ctx.clearRect(0,0,1024,800);
      ctx.strokeStyle = "#daefff";
      for (const drop of drops) {
        drop.y += drop.speed*dt;
        const slant = .15 + wind + .04*Math.cos(now/2800);
        drop.x -= slant*drop.speed*dt;
        if (drop.y > 630 || drop.x < 0) {
          drop.x = Math.random()*1120;
          drop.y = -24;
        }
        const length = drop.speed*.045;
        ctx.globalAlpha = drop.alpha;
        ctx.beginPath();
        ctx.moveTo(drop.x,drop.y);
        ctx.lineTo(drop.x+length*slant,drop.y-length);
        ctx.stroke();
      }
    }
    raf = requestAnimationFrame(rain);
  }
  function update() {
    cancelAnimationFrame(raf);
    if (!ctx || reduced.matches || document.body.classList.contains("motion-stopped")) return;
    previous = performance.now();
    raf = requestAnimationFrame(rain);
  }
  room.addEventListener("pointermove", event => {
    target = .22*(.5-event.clientX/innerWidth);
  });
  room.addEventListener("pointerleave", () => {target=0});
  new ResizeObserver(size).observe(room);
  document.querySelector("header.hero").addEventListener("playstate", update);
  reduced.addEventListener("change", () => {size();update()});
  size();
  update();
  if (miniature) return;

  const heart = room.querySelector(".cat span");
  room.querySelector(".cat").addEventListener("click", () => {
    heart.getAnimations().forEach(animation => animation.cancel());
    heart.animate(reduced.matches ? [{opacity:1},{opacity:0}] : [
      {opacity:0,scale:.4,translate:"0 0"},
      {opacity:1,scale:1.2,translate:"5px -16px",offset:.28},
      {opacity:1,scale:1,translate:"-4px -24px",offset:.55},
      {opacity:0,scale:.8,translate:"6px -45px"}
    ],{duration:1200});
  });

})();

(() => {
  if (document.body.dataset.design === "sunset" || new URLSearchParams(location.search).has("thumbnail")) return;
  const calendar = document.querySelector(".calendar");
  for(let i=0;i<98;i++) {
    const square=document.createElement("i");
    square.style.setProperty("--level", String(.09 + .84*Math.pow(Math.abs(Math.sin(i*17.71)*Math.cos(i*.73)),1.1)));
    square.style.setProperty("--delay", (i % 14)*.056+"s");
    calendar.append(square);
  }
  const reveal = new IntersectionObserver(entries=>{
    for (const entry of entries) if (entry.isIntersecting) {
      entry.target.classList.add("illustrate");
      reveal.unobserve(entry.target);
    }
  });
  reveal.observe(document.querySelector(".extras"));
})();

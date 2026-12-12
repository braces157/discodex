(() => {
  const stage = document.querySelector(".pulse");
  const canvas = stage.querySelector("canvas");
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  const reduced = matchMedia("(prefers-reduced-motion: reduce)");
  const mini = new URLSearchParams(location.search).has("thumbnail");
  const colors = {
    running: [[182,255,75],[35,227,189]],
    waiting: [[255,210,83],[255,106,61]],
    done: [[54,238,169],[95,193,255]]
  };
  const palette = colors.running.map(side => side.slice());
  let frame, last, t = 0, x = 0, y = 0, tx = 0, ty = 0;
  let w, h, grid;
  const dust = Array.from({length:340}, () => ({
    x:Math.random() * 1440, y:Math.random() * 500, r:Math.random() * 1.4, phase:Math.random()*6.28
  }));
  const clamp = n => Math.max(0, Math.min(1,n));

  function size() {
    const density = mini ? .65 : Math.min(devicePixelRatio,1.6);
    w = canvas.clientWidth;
    h = canvas.clientHeight;
    canvas.width = w * density;
    canvas.height = h * density;
    ctx.setTransform(canvas.width / 1440, 0, 0, canvas.height / 500, 0, 0);
    grid = ctx.createLinearGradient(0,0,0,500);
    grid.addColorStop(0,"rgba(210,255,250,0)");
    grid.addColorStop(.5,"rgba(210,255,250,.15)");
    grid.addColorStop(1,"rgba(210,255,250,0)");
    paint(0);
  }
  function paint(dt) {
    t += dt;
    const ease = 1 - Math.exp(-dt*6);
    x += (tx-x)*ease;
    y += (ty-y)*ease;
    const theme = colors[stage.dataset.state] || colors.running;
    const paused = reduced.matches || document.body.classList.contains("motion-stopped");
    for (let s=0;s<2;s++) for(let k=0;k<3;k++) {
      const value = theme[s][k];
      palette[s][k] += (value-palette[s][k])*(paused ? 1 : ease*.6);
    }
    ctx.clearRect(0,0,1440,500);
    ctx.globalCompositeOperation = "source-over";
    ctx.fillStyle=grid;
    for (let u=0;u<1440;u+=14) for (let v=10;v<500;v+=14) ctx.fillRect(u,v,1.4,1.4);
    ctx.globalCompositeOperation = "lighter";
    for (const side of [0,1]) {
      ctx.save();
      if (side) {ctx.translate(1440,0);ctx.scale(-1,1)}
      const hue = palette[side].map(Math.round).join(",");
      const color = a => "rgba("+hue+","+a+")";
      const angle = t*1.42 + side*2.3;
      const drift = x*(side ? -1 : 1);
      const px = 290+45*Math.sin(angle*.44)+drift*97;
      const py = 230+36*Math.sin(angle)+y*78;
      const glow = ctx.createRadialGradient(px,py,15,px,py,260);
      glow.addColorStop(0,color(.20));
      glow.addColorStop(.58,color(.078));
      glow.addColorStop(1,color(0));
      ctx.fillStyle = glow;
      ctx.fillRect(0,0,720,500);
      // Precompute each ribbon's centerline and twisting cross-section once per frame.
      const spans = [];
      const step = mini ? 8 : 4;
      for (let u=0;u<=720;u+=step) {
        const k = Math.min(1,(715-u)/420);
        const d = Math.exp(-(((u-px)/160)**2));
        const a = u*.0105 + angle*.6 + drift*.6;
        const b = u*.015 - angle*.88;
        const c = Math.sin(a*.45+angle*.6);
        const center = 250 + k*(54*Math.sin(a)+39*Math.sin(b)+22*c+84*y*d);
        const width = k*(99*Math.sin(a+1.8)+37*Math.cos(b-.45));
        spans.push([u,center,width,49*k*Math.cos(a*1.5 + angle)]);
      }
      const count = mini ? 42 : w<680 ? 46 : 86;
      ctx.lineWidth = mini || w<680 ? 1.5 : .83;
      for(let line=0;line<count;line++) {
        const fraction = line/(count-1);
        const offset = 2*fraction-1;
        const twist = Math.sin(Math.PI*fraction);
        ctx.strokeStyle = color(.073+.29*Math.pow(Math.abs(offset),7));
        ctx.beginPath();
        for(const [u,center,width,ridge] of spans) {
          ctx.lineTo(u,center + width*offset + ridge*twist);
        }
        ctx.stroke();
      }
      // Short packets of light run down the moving tracks toward the popup.
      for (let i=0;i<10;i++) {
        const tip = (t*(105+i*8)+i*133+side*42)%650;
        const z = Math.cos(i*2.1+side);
        const bend = Math.sin(Math.PI*(z+1)*.5);
        const tail = ctx.createLinearGradient(tip-108,0,tip,0);
        tail.addColorStop(0,color(0));
        tail.addColorStop(1,color(.92));
        ctx.strokeStyle=tail;
        ctx.lineWidth=w<680?3:1.75;
        ctx.beginPath();
        for(let j=Math.max(0,Math.floor((tip-108)/step));j<=Math.floor(tip/step);j++){
          const [u,center,width,ridge] = spans[j];
          ctx.lineTo(u,center + width*z + bend*ridge);
        }
        ctx.stroke();
      }
      ctx.restore();
    }
    for(const p of dust){
      const u = (p.x+t*6*p.r)%1440;
      const v = p.y + 11*Math.sin(t+p.phase);
      const a = clamp(1-Math.abs(v-250)/220)*(.42+.36*Math.cos(t*2+p.phase));
      ctx.fillStyle="rgba(216,255,233,"+a+")";
      ctx.fillRect(u,v,p.r+1,p.r+1);
    }
  }
  function loop(now) {
    const dt = (now-last)/1000;
    if(dt >= (mini ? .08 : .022)){
      last=now;
      paint(Math.min(dt,.12));
    }
    frame=requestAnimationFrame(loop);
  }
  function resume() {
    cancelAnimationFrame(frame);
    if (!w) return;
    paint(0);
    if(!reduced.matches && !document.body.classList.contains("motion-stopped")){
      last=performance.now();
      frame=requestAnimationFrame(loop);
    }
  }
  document.addEventListener("pointermove",event=>{
    if (event.pointerType==="touch") return;
    tx=event.clientX/innerWidth*2-1;
    ty=event.clientY/innerHeight*2-1;
  },{passive:true});
  document.addEventListener("pointerleave",()=>{tx=ty=0});
  new ResizeObserver(size).observe(canvas);
  new MutationObserver(resume).observe(stage,{attributes:true,attributeFilter:["data-state"]});
  stage.addEventListener("playstate",resume);
  reduced.addEventListener("change",resume);
  size();
  resume();
})();

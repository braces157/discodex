// A shared pixel landscape. Position, parallax and the cat's gait all come
// from scroll distance, so the scene can be scrubbed in either direction.
(() => {
  if (document.body.dataset.design !== "console") return;
  const reduced = matchMedia("(prefers-reduced-motion: reduce)");
  const landscape = document.querySelector(".panorama");
  const wallpaper = document.querySelector(".wallpaper");
  const screens = [landscape,wallpaper];
  const visible = new Set();
  const ink = "#191a18";
  const clamp = x => Math.min(1,Math.max(0,x));
  const noise = i => {
    const hash = Math.sin(i * 57.431 + 1.63) * 4337.075;
    return hash - Math.floor(hash);
  };
  function draw(canvas) {
    const rect = canvas.getBoundingClientRect();
    if (!rect.width || !rect.height) return;
    const desktop = canvas === wallpaper;
    const progress = reduced.matches ? .5 : clamp((innerHeight - rect.top) / (innerHeight + rect.height));
    const height = desktop ? 152 : 90;
    const width = Math.round(height * rect.width/rect.height);
    if (canvas.width !== width || canvas.height !== height) {
      canvas.width = width;
      canvas.height = height;
    }
    const c = canvas.getContext("2d");
    if (!c) return;
    const horizon = height - 8;
    const shift = Math.floor(progress*80);
    const sky = c.createLinearGradient(0,0,0,height);
    sky.addColorStop(0,desktop ? "#322c47" : "#eeede7");
    sky.addColorStop(.33,desktop ? "#cc5c53" : "#f7e8d1");
    sky.addColorStop(.83,desktop ? "#ffbd68" : "#ffbc78");
    function dot(color,x,y,w=1,h=1) {
      c.fillStyle = color;
      c.fillRect(Math.round(x),Math.round(y),w,h);
    }
    function line(color,x1,y1,x2,y2) {
      const steps = Math.ceil(Math.max(Math.abs(x2-x1),Math.abs(y2-y1)));
      for (let i=0;i<=steps;i++) {
        const t = i/steps;
        dot(color,x1+(x2-x1)*t,y1+(y2-y1)*t);
      }
    }
    dot(sky,0,0,width,height);
    const sunX = width*(desktop ? .76 : .68) + progress*12;
    const sunY = height*.46 + 9 - progress*14;
    const radius = desktop ? 23 : 20;
    for (let y=-radius;y<=radius;y++) {
      if (y>1 && y%4===0) continue;
      const r = Math.round(Math.sqrt(radius*radius-y*y));
      dot(desktop ? "#ffe8a3" : "#ff6129",sunX-r,sunY+y,2*r);
    }
    for (let n=0;n<width/28;n++) {
      const x = noise(n+18)*(width+50)-shift*.3;
      const y = height*(.12 + noise(n)*.35);
      dot("#fff9e87a",x,y,Math.round(11+noise(n+3)*28));
      dot("#fff9e881",x+5,y-1,8,1);
    }
    // Flocks of birds above the valley.
    for(let i=0;i<6;i++){
      const x = width*.38 + i*7 - progress*24;
      const y = height*.24 + Math.sin(i*2.8)*4;
      dot("#6b473d",x,y);
      dot("#6b473d",x-2,y-1,2);
      dot("#6b473d",x+1,y-1,2);
    }
    function pine(color,x,y,h) {
      dot(color,x,y-h,1,h);
      for (let i=1;i<h-1;i++) {
        const r = Math.floor(i*.19 + (i%4)*.4);
        dot(color,x-r,y-h+i,2*r+1);
      }
    }
    const ridges = desktop ? ["#c45a43","#803839","#482633","#241e28"] : ["#f9a368","#e97948","#a04836","#462d2a"];
    ridges.forEach((color,n) => {
      const offset = Math.round(shift * [.08,.22,.4,.74][n]);
      for(let x=-6;x<=width+6;x++) {
        const j = x+offset+72*n;
        const peak = Math.sin(j*.037)*6 + Math.sin(j*.081)*3.4 +
          Math.cos(j*.014)*8 + Math.sin(j*.25)*1.2 + noise(j)*2;
        const y = Math.round(height*(.53+n*.118) + peak*(1-n*.12));
        dot(color,x,y,1,height-y);
        if (n>=2 && noise(j+1)>.68) pine(color,x,y+2,Math.floor(3+noise(j)*n*3));
      }
    });
    // Radio tower and the two support cables.
    const mast = Math.floor(width*.22 + 18 - shift*.44);
    const top = horizon - (desktop ? 66 : 54);
    const rust = "#482d2a";
    for (const sign of [-1,1]) {
      line(rust,mast,top,mast+sign*7,horizon);
      line(rust,mast,top+11,mast+sign*31,horizon);
      for(let i=0;i<6;i++) line(rust,mast+sign*i,top+i*8,mast-sign*(i+1),top+8+i*8);
    }
    dot(rust,mast-4,top+10,9,2);
    dot(rust,mast-2,top+5,5);
    dot("#ff4923",mast-1,top-2,3,3);
    for (const side of [-1,1]) {
      for(let i=0;i<2;i++) {
        const r = 5 + (shift/5+i*8)%16;
        for(let a=-.8;a<=.8;a+=.06) dot("#fff9ddba",mast+side*Math.cos(a)*r,top+Math.sin(a)*r);
      }
    }
    for(let x=0;x<width;x++) {
      const j = x+shift;
      const y = horizon - Math.round(2+Math.sin(j*.08)*2 + Math.sin(j*.034)*3);
      dot(ink,x,y,1,height-y);
      if(noise(j*9)>.86) pine(ink,x,y+2,Math.floor(4+noise(j+7)*15));
    }
    // Foreground posts, sagging wire and a lit strip of track.
    const spacing = desktop ? 129 : 186;
    for(let x= -Math.floor(shift*1.15);x<=width+spacing;x+=spacing) {
      const post = horizon-34;
      dot(ink,x-1,post,3,35);
      dot(ink,x-6,post+3,13,2);
      dot(ink,x-4,post+7,9);
      for (let k=0;k<spacing;k++) {
        const y = Math.round(9*Math.sin(k*Math.PI/spacing));
        dot(ink,x+k,post+2+y);
        dot(ink,x+k,post+6+y);
      }
    }
    if (desktop) return;
    dot(ink,0,horizon,width,8);
    dot("#a99d84",0,horizon+1,width,1);
    for (let x=0;x<width;x++) if(noise(x+shift)>.87) dot("#5f5244",x,horizon+3,2);
    const paw = Math.floor(progress*54)%4;
    const jump = Math.max(0,1-Math.pow((progress-.62)*10,2));
    const foot = horizon - Math.round(jump*16);
    const cat = Math.round(4+(width-30)*progress);
    for(let i=0;i<9;i++) dot("#ffd993",cat-3-i*3,foot-1-noise(i+paw)*5,i%2+1);
    c.translate(cat,foot);
    c.scale(1.25,1.25);
    const fur = "#ff6c25", white = "#fff4d4";
    const stretch = [0,2,0,-2][paw];
    const bob = paw%2;
    dot(ink,4,-8,15,8);
    dot(fur,5,-8-bob,13,6);
    dot(white,6,-4-bob,10,2);
    dot(fur,3,-9-bob,4,3);
    dot(fur,1,-11-bob,3,4);
    dot(white,0,-12-bob,3,2);
    dot(fur,5-stretch,-3,3,3);
    dot(fur,14+stretch,-3,3,3);
    dot(white,6-stretch,-1,3);
    dot(white,15+stretch,-1,3);
    dot(fur,12,-13-bob,10,8);
    dot(fur,12,-16-bob,2,4);
    dot(fur,19,-16-bob,2,4);
    dot(fur,14,-14-bob,1,2);
    dot(white,15,-9-bob,8,4);
    dot(ink,18,-11-bob,2,3);
    dot(ink,22,-9-bob);
    dot("#b93412",6,-8-bob,2,3);
    dot("#b93412",9,-8-bob,1,2);
    c.resetTransform();
  }

  let scheduled = false;
  function schedule() {
    if (scheduled || !visible.size) return;
    scheduled = true;
    requestAnimationFrame(() => {
      scheduled = false;
      visible.forEach(draw);
    });
  }
  const observer = new IntersectionObserver(entries => {
    for (const entry of entries) {
      if (entry.isIntersecting) visible.add(entry.target);
      else visible.delete(entry.target);
    }
    schedule();
  },{rootMargin:"150px"});
  for (const screen of screens) {
    draw(screen);
    observer.observe(screen);
  }
  window.addEventListener("scroll",() => { if (!reduced.matches) schedule() },{passive:true});
  window.addEventListener("resize",schedule);
  reduced.addEventListener("change",schedule);
})();

(() => {
  const trigger = document.querySelector("[data-tour]");
  const assets = new URL("../assets/",document.currentScript.src);
  const reduced = matchMedia("(prefers-reduced-motion: reduce)");
  const chapters = [
    ["Start a run", "Keep working in your editor while your agents run."],
    ["Check progress", "Hover at the top of the screen to see both agents."],
    ["Needs input", "Discodex flags the wait. Approve the change in your editor."],
    ["Finished", "The top bar shows when the run finishes."],
    ["Usage", "Open Workbench to review usage and estimated API costs."]
  ];
  const dialog = document.createElement("dialog");
  dialog.className = "product-tour";
  dialog.setAttribute("aria-label","Discodex product demo with sample data");
  dialog.innerHTML = `
    <div class="tour-heading"><img src="${assets}discodex-64.png" alt="">Discodex<span>Sample run</span>
      <button class="tour-close" aria-label="Close demo">×</button>
    </div>
    <div class="tour-stage" aria-hidden="true">
      <div class="editor">
        <div class="file"><span>atlas-api</span> / src / routes.rs</div>
        <pre><b>pub fn</b> <i>routes</i>() -&gt; Router {
    Router::<i>new</i>()
        .route(<u>"/health"</u>, get(health))
        .route(<u>"/agents"</u>, get(agents))
}</pre>
        <div class="terminal"><small>Terminal</small><p>❯ <span class="command"></span><i></i></p><p class="result"></p></div>
        <div class="approval">Allow Codex to update the test fixtures?<span>Approve</span></div>
      </div>
      <div class="tour-hud">
        <div><strong>2 agents working</strong><span>Discodex</span></div>
        <div><img src="${assets}logos/codex.png" alt=""><div>atlas-api<small class="tour-task"></small></div><time>3m 03s</time></div>
        <div class="second-run"><img src="${assets}logos/claude-code.png" alt=""><div>orbit-web<small>Claude Code · Editing files</small></div><time>2m 48s</time></div>
      </div>
      <svg class="demo-pointer" viewBox="0 0 25 30"><path d="M2 2L22 17L13 18L9 27Z" fill="white" stroke="#141414" stroke-width="2"/></svg>
      <div class="summary-panel">
        <div class="report-title"><img src="${assets}discodex-64.png" alt="">Usage overview <span>7 days</span></div>
        <div class="kpis"><div>Tokens<b></b></div><div>Est. API cost<b></b></div><div>Cache hit<b></b></div></div>
        <svg class="report" viewBox="0 0 490 105" preserveAspectRatio="none">
          <defs><linearGradient id="area-fill" x2="0" y2="1"><stop stop-color="#55a6ff" stop-opacity=".48"/><stop offset="1" stop-color="#55a6ff" stop-opacity="0"/></linearGradient></defs>
          <path d="M0 87 C40 29 47 17 82 27 S136 45 166 75 S216 74 245 57 S304 23 326 15 S379 12 405 13 S449 34 490 91 V105 H0Z" fill="url(#area-fill)"/>
          <path d="M0 87 C40 29 47 17 82 27 S136 45 166 75 S216 74 245 57 S304 23 326 15 S379 12 405 13 S449 34 490 91" fill="none" stroke="#79baff" stroke-width="2.5"/>
        </svg>
        <div class="chart-labels"><span>7 days ago</span><span>Today</span></div>
      </div>
    </div>
    <div class="tour-description" aria-live="polite"></div>
    <div class="tour-chapters">${chapters.map(([title])=>'<button>'+title+'</button>').join("")}</div>
    <div class="tour-controls">
      <button aria-label="Pause demo" class="play-tour"></button>
      <input type="range" min="0" max="20" step=".1" value="0" aria-label="Demo timeline">
      <output aria-live="off">0:00 / 0:20</output>
      <a href="${document.querySelector("#usage") ? "#usage" : "#workbench"}">Workbench ↗</a>
    </div>`;
  document.body.append(dialog);
  const find = sel => dialog.querySelector(sel);
  const controls = [...dialog.querySelectorAll(".tour-chapters button")];
  const play = find(".play-tour");
  const seek = find("input");
  const camera = find(".tour-stage");
  const pointer = find(".demo-pointer");
  const kpis = dialog.querySelectorAll(".kpis b");
  const hud = find(".tour-hud");
  const editor = find(".editor");
  const summary = find(".summary-panel");
  const duration = Number(seek.max);
  let t = 0, last, frame, previous = -1, playing = false;
  const clamp = n => Math.max(0,Math.min(1,n));
  const ease = (start,length) => 1 - Math.pow(1-clamp((t-start)/length),3);

  function draw() {
    const chapter = Math.min(chapters.length-1, Math.floor(t/4));
    if (chapter !== previous) {
      previous = chapter;
      camera.dataset.chapter = chapter;
      controls.forEach((button,i)=>button.setAttribute("aria-pressed",String(chapter===i)));
      find(".tour-description").textContent = chapters[chapter][1];
    }
    seek.value=t;
    const seconds = Math.floor(t);
    find("output").textContent = "0:" + String(seconds).padStart(2,"0") + " / 0:20";
    const time = reduced.matches ? chapter * 4 + 2.2 : t;
    const typing = Math.round(10*clamp((time-.35)/1.42));
    find(".command").textContent = "cargo test".slice(0,typing);
    find(".result").textContent = time<2 ? "" : time<8 ? "Running integration tests…" : time<11 ? "Waiting for permission" : time<12 ? "Updating fixtures…" : "✓ 24 passed · 0 failed";
    const ready = time>=10.8;
    find(".approval span").textContent = ready ? "Approved ✓" : "Approve";
    find(".approval").classList.toggle("approved",ready);
    const done = chapter === 3;
    const waiting = chapter === 2 && !ready;
    find(".tour-hud strong").textContent = done ? "Recently finished" : waiting ? "1 waiting on you" : "2 agents working";
    find(".tour-task").textContent = "Codex · " + (done ? "Tests passed" : waiting ? "Needs input" : ready ? "Updating fixtures" : "Running Rust tests");
    find(".tour-hud time").textContent = "3m " + String(3 + Math.min(12,seconds)).padStart(2,"0")+"s";
    const otherTime = 168 + seconds;
    find(".second-run time").textContent = Math.floor(otherTime / 60) + "m " + String(otherTime%60).padStart(2,"0")+"s";
    if (!reduced.matches) {
      const pointUp = ease(2.6,1.4), pointDown = ease(8.75,1.95);
      const box = camera.getBoundingClientRect();
      const target = find(".approval span").getBoundingClientRect();
      const targetX = 100 * (target.left + target.width*.62 - box.left) / box.width;
      const targetY = 100 * (target.top + target.height*.65 - box.top) / box.height;
      pointer.style.left = (22+28*pointUp+(targetX-50)*pointDown)+"%";
      pointer.style.top = (73-71*pointUp+(targetY-2)*pointDown)+"%";
      pointer.style.opacity = String(ease(.8,.55)*(1-ease(5.6,.5)+ease(8.5,.3)-ease(11,.5)));
      pointer.style.scale = String(1-.25*(ease(10.63,.15)-ease(10.85,.22)));
      const drop = ease(4,.64)-ease(15.55,.45);
      hud.style.transform = "translateY("+(-106*(1-drop))+"%)";
      editor.style.opacity = String(ease(0,.5)*(1-ease(15.6,.46)));
      editor.style.scale = String(.94+.06*ease(0,1)-.045*drop);
      summary.style.transform = "translateY("+(30*(1-ease(16,.7)))+"px)";
      summary.style.opacity = String(ease(16,.52));
    } else {
      pointer.hidden = true;
      hud.hidden = chapter===0 || chapter===4;
      editor.hidden = chapter===4;
      summary.hidden = chapter!==4;
    }
    if (chapter===4) {
      const p = reduced.matches ? 1 : ease(16.15,1.95);
      kpis[0].textContent = (21.46*p).toFixed(2)+"M";
      kpis[1].textContent = "$"+(20.87*p).toFixed(2);
      kpis[2].textContent = Math.round(80*p)+"%";
      find(".report").style.clipPath = "inset(0 "+(100-100*p)+"% 0 0)";
    }
  }
  function update(now) {
    if (now-last>30) {
      t = Math.min(duration,t + (now-last)/1000);
      last=now;
      draw();
    }
    if(t >= duration) setPlayback(false);
    else frame=requestAnimationFrame(update);
  }
  function setPlayback(on) {
    cancelAnimationFrame(frame);
    playing=on;
    if(on) {
      if(t>=duration)t=0;
      last=performance.now();
      frame=requestAnimationFrame(update);
    }
    play.setAttribute("aria-label",on?"Pause demo":t>=duration?"Replay demo":"Play demo");
    play.textContent = on ? "Ⅱ" : t>=duration ? "↻" : "▶";
  }
  play.onclick=()=>setPlayback(!playing);
  seek.oninput=()=>{t=Number(seek.value);draw();setPlayback(false)};
  controls.forEach((button,i)=>button.onclick=()=>{
    t=i*4+.85;
    draw();
    setPlayback(playing);
  });
  trigger.addEventListener("click",()=>{
    dialog.showModal();
    document.dispatchEvent(new Event("tourchange"));
    t=0;
    draw();
    setPlayback(!reduced.matches);
  });
  dialog.addEventListener("keydown",event=>{
    if(event.code==="Space" && !event.target.closest("button,a,input")) {
      event.preventDefault();
      setPlayback(!playing);
    }
  });
  dialog.onclick=e=>{if(e.target===dialog)dialog.close()};
  find(".tour-close").onclick=()=>dialog.close();
  find(".tour-controls a").onclick=()=>dialog.close();
  dialog.onclose=()=>{
    setPlayback(false);
    document.dispatchEvent(new Event("tourchange"));
  };
  document.addEventListener("visibilitychange",()=>{if(document.hidden && dialog.open)setPlayback(false)});
  reduced.addEventListener("change",()=>{
    if(dialog.open){setPlayback(false);dialog.close()}
    for (const el of [hud,editor,summary,pointer]) {
      el.hidden=false;
      el.removeAttribute("style");
    }
  });
})();

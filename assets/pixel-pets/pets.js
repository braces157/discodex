/* Console pets. Zero dependencies. All dimensions are integer canvas pixels.
   PixelPets.draw(canvas, "sunny", frame, "idle") — frame 0..15 at 8 fps. */
(function (root) {
  "use strict";
  const pets = [
    ["sunny", "Sprout tabby"], ["mochi", "Strawberry bunny"],
    ["basil", "Pocket dragon"], ["maple", "Red panda"], ["beat", "DJ penguin"],
    ["luna", "Midnight tuxedo"], ["pip", "Daisy frog"], ["toast", "Corgi"],
    ["nori", "Axolotl"], ["boo", "Little ghost"],
    ["yuki", "Arctic fox"], ["button", "Mushroom bear"], ["echo", "Fruit bat"],
    ["pico", "Hatchling"], ["bandit", "Raccoon"]
  ];
  const ink="#241e2c", milk="#fff4d7", snow="#fffdf1", blush="#ff9081",
    coral="#fa5343", berry="#bf3145", gold="#ffb42a", lemon="#ffe377",
    moss="#43a956", green="#92df61", sky="#66d8f5", blue="#437de2";
  const labels = {
    idle: "Idle", thinking: "Thinking", running: "Running tools",
    waiting: "Waiting", "needs-input": "Needs input", done: "Done"
  };
  const states = Object.keys(labels);
  const aliases = {
    planning: "thinking", run: "running", runningtools: "running", "running-tools": "running",
    waitingforinput: "needs-input", "waiting-for-input": "needs-input", input: "needs-input",
    completed: "done", finished: "done"
  };
  function stateFor(label) {
    const key = String(label).trim().toLowerCase().replace(/[ _]+/g,"-");
    if (states.includes(key)) return key;
    return Object.hasOwn(aliases,key) ? aliases[key] : "idle";
  }
  // Outside edge and inner color of the paw, wing, or flipper.
  const paws = {
    sunny:["#e97920",milk], mochi:["#edacb4",snow], basil:["#259b85","#68d9a5"],
    maple:["#332336","#98503d"], beat:["#232840","#546899"], luna:["#343356",milk],
    pip:["#4ba552","#a4df54"], toast:["#c56832",milk], nori:["#e36593","#ffb8c8"],
    boo:["#bab2fa","#ede8ff"], yuki:["#9ecaf1",snow], button:["#874238","#cf8357"],
    echo:["#684eab","#ac8be9"], pico:["#ed9d23","#ffdc49"], bandit:["#262339","#65657e"]
  };
  function draw(canvas,id,frame=0,state="idle") {
    if (!pets.some(([name])=>id===name)) throw new Error("Unknown pet: "+id);
    const ctx=canvas.getContext("2d");
    const f=((Math.floor(frame)%16)+16)%16;
    state = stateFor(state);
    const idle=state==="idle", thinking=state==="thinking", typing=state==="running";
    const passive=state==="waiting", wait=state==="needs-input", happy=state==="done";
    const wave=[0,1,2,2,3,2,1,0,0,-1,-2,-2,-3,-2,-1,0];
    const flick=wave[typing ? (2*f)%16 : f];
    const hop = happy ? [0,-1,-3,-4,-3,-1,0,0][f%8]
      : wait ? [0,-2,-3,-1,0,0,0,0][f%8] : 0;
    const bob = typing ? [0,1,2,1][f%4] : (f>=5 && f<=11 ? 1 : 0);
    const lean = thinking ? (f<8 ? -2 : -1) : typing ? Math.sign(flick) : 0;
    const twitch=f===3 || f===4 ? 2 : 0;
    const blink=idle ? f>=9 && f<=13 : f===12 && !wait;
    const gaze=wait || thinking ? -1 : passive ? Math.sign(flick) : 0;
    ctx.save();
    ctx.imageSmoothingEnabled=false;
    ctx.clearRect(0,0,60,68);
    const poseY=hop + (thinking ? 4 : 0);
    ctx.translate(0,poseY);
    const r=(color,x,y,w=1,h=1)=>{
      ctx.fillStyle=color; ctx.fillRect(x,y,w,h);
    };
    // Draw reflected details around the center seam between columns 29 and 30.
    const pair=(color,x,y,w,h)=>{r(color,x,y,w,h);r(color,60-x-w,y,w,h)};
    function box(color,x,y,w,h,k=2) {
      r(color,x+k,y,w-k*2,h);
      r(color,x,y+k,w,h-k*2);
      if(k>2)r(color,x+2,y+2,w-4,h-4);
    }
    function star(x,y,color=lemon,size=2) {
      r(color,x-size,y,2*size+1,1);r(color,x,y-size,1,2*size+1);
      if(size>=3)r(color,x-1,y-1,3,3);
    }
    function eyes(y=29,x=21,color=ink) {
      for(const a of [x,57-x]){
        if(happy){r(color,a-1,y+2,5,2);r(color,a,y+1,3,1)}
        else if(blink)r(color,a-1,y+3,5,1);
        else if (typing) r(color,a+Math.sign(flick),y+2,3,4);
        else r(color,a+gaze,y-(thinking ? 1 : 0),3,5);
      }
    }
    function smile(y=35,color=ink) {
      if(wait){r(color,29,y,2,3);return}
      r(color,28,y,4,2);pair(color,26,y-1,2,2);
    }
    function nose(y=34) {
      r(ink,28,y,4,2);r(ink,29,y+2,2);
      if(wait){r(ink,29,y+3,2,2);return}
      pair(ink,26,y+3,3);pair(ink,25,y+2,1);
    }
    function body(fur,shade,bib=milk,paws=bib) {
      box(shade,18,36,24,20,4);
      box(fur,18,36,24,17,4);
      r(shade,20,39,20,5);
      box(bib,24,41,12,13,2);
      pair(fur,18,44,6,9);
      pair(shade,22,47,2,5);
      pair(paws,18,52,10,4);
      pair(paws,20,51,6,1);
      pair(shade,27,54,1,2);
    }
    function head(fur,shade) {
      ctx.save();ctx.translate(lean,bob);
      box(shade,13,20,34,22,4);
      box(fur,13,20,34,20,4);
      r(fur,19,19,22,2);
    }
    function chin(color=milk) {
      r(color,15,33,30,5);r(color,17,36,26,4);r(color,21,39,18,3);
      r(color,24,31,12,6);
    }
    function ears(fur,inside) {
      for(let i=0;i<5;i++)pair(fur,15,11+i*2,3+2*i,3);
      pair(fur,15,21,11,5);pair(inside,17,15,2,7);pair(inside,19,18,2,4);
      pair(inside,21,20,2,2);
    }
    function scarf(base,shade) {
      r(shade,20,42,20,4);r(base,19,41,22,3);
      r(shade,34,44,5,7);r(base,36,44,5,5);r(base,38,48,5,3);
      r(shade,38,51,5,1);
    }
    function tail(fur,shade,tip) {
      r(shade,38,50,12,4);r(fur,38,47,13,5);
      r(fur,47,43,6,7);r(shade,51,46,2,4);
      r(fur,49,38+flick,6,9-flick);r(tip,49,35+flick,6,6);
      r(tip,51,34+flick,3,2);
    }
    function sprout(x,y) {
      r(moss,x,y,2,5);r(moss,x-5,y-2,6,3);
      r(green,x-6,y-3,5,3);r(moss,x+1,y-3,5,3);
      r(green,x+3,y-5,5,4);r(green,x+1,y-3,4,3);
    }
    function flower(x,y) {
      box(snow,x-2,y-6,5,5,1);box(snow,x-2,y+2,5,5,1);
      box(snow,x-6,y-2,5,5,1);box(snow,x+2,y-2,5,5,1);
      box(gold,x-2,y-2,5,5,1);r(lemon,x-1,y-1,2,2);
    }
    switch(id) {
      case "sunny": {
        const fur="#ffbc30",shade="#e97920";
        tail(fur,shade,milk);r(shade,48,43,6,2);
        body(fur,shade);scarf(coral,berry);
        head(fur,shade);ears(fur,"#ff956a");
        pair(shade,13,28,5,2);pair(shade,13,32,4,2);
        pair(shade,24,20,3,4);r(shade,29,19,2,7);
        chin();eyes();nose();sprout(30+twitch,16);
        break;
      }
      case "mochi": {
        const fur="#fff5ec",shade="#edacb4";
        box(snow,39,44,9,9,3);
        body(fur,shade,"#ffd5d1",snow);
        head(fur,shade);
        box(fur,18,6+twitch,9,18-twitch,3);
        box("#ff99ad",21,9+twitch,4,11-twitch,1);
        box(fur,33,6,10,18,3);box(fur,39,6,10,9,3);
        box(fur,44,9,7,9+twitch,2);r(shade,44,16+twitch,5,2);
        r("#ff99ad",36,10,4,10);
        pair("#ffa7ad",16,34,5,3);eyes(29,20);
        r("#eb7487",28,33,4,2);pair(ink,27,36,3,1);pair(ink,26,35,1,1);
        r(moss,29,44,2,2);box(berry,24,45,12,7,2);
        box(coral,24,44,12,7,2);r(coral,27,50,6,3);r(berry,29,53,2);
        r(green,26,43,8,2);r(moss,29,44,2,2);
        pair(lemon,27,47,1,2);r(milk,29,50,2);
        pair(fur,20,45,5,5);
        break;
      }
      case "basil": {
        const fur="#68d9a5",shade="#259b85";
        const lift=Math.round(flick/2);
        pair(shade,5,34+lift,4,12);pair(shade,8,38+lift,11,10);
        pair("#abea83",8,38+lift,5,6);pair("#abea83",13,42+lift,4,6);
        pair(fur,5,33+lift,4,4);pair(fur,9,36+lift,4,4);
        body(fur,shade,lemon,fur);r("#edac42",25,47,10,2);
        pair(milk,20,54,2,2);pair(milk,24,54,2,2);
        head(fur,shade);
        pair(gold,17,12,6,10);pair(lemon,17,11,4,8);pair(lemon,15,9,4,5);
        pair(fur,8,21,9,6);pair(fur,11,26,7,3);pair(shade,11,23,5,2);
        r("#38b691",26,15,8,5);r(fur,28,12,4,6);
        pair(shade,16,32,3,2);eyes(27,20);
        box("#bcf4b1",21,33,18,9,3);pair(shade,25,35,2,2);smile(39);
        break;
      }
      case "maple": {
        const fur="#f36930",shade="#a73128",brown="#512c36";
        box(shade,37,43,18,10,3);box(fur,44,33+flick,12,16-flick,4);
        r(shade,44,42,12,3);r(shade,41,47,9,4);
        r(milk,47,32+flick,6,4);
        body("#613235","#332336","#a7482c","#432834");
        pair("#422537",21,44,4,6);pair("#df7748",20,53,3,1);
        head(fur,shade);
        pair(milk,13,15,10,9);pair(milk,15,13,6,3);pair(brown,15,16,6,6);
        box(fur,15,20,30,17,3);pair(milk,19,25,6,3);
        pair(shade,17,29,9,8);pair(milk,13,31,5,6);pair(milk,16,35,5,4);
        pair(milk,20,37,4,4);box(milk,23,33,14,9,3);eyes();nose();
        break;
      }
      case "beat": {
        const fur="#364473",shade="#232840";
        body(fur,shade,milk,gold);pair(fur,14,42,6,8);pair(shade,14,48,4,3);
        head(fur,shade);
        box(fur,16,16,28,22,6);
        pair(milk,17,27,11,11);pair(milk,20,25,7,4);
        box(milk,17,32,26,10,4);eyes(29,21);
        r(gold,26,34,8,3);r("#ef7924",28,37,4,2);
        r(gold,19,13,22,3);pair(gold,15,15,5,4);pair(gold,12,18,4,10);
        pair(ink,9,26,8,12);pair("#ff8832",8,27,7,10);pair(lemon,8,29,3,6);
        if(idle){r("#55c2f3",49,14+flick,2,8);r(sky,50,14+flick,5,3);r(sky,46,20+flick,5,3)}
        break;
      }
      case "luna": {
        const fur="#504e82",shade="#343356";
        tail(fur,shade,"#aaa1e7");body(fur,shade);
        r("#9264dc",19,41,22,4);box(gold,27,43,6,6,1);r(lemon,28,44,3,2);
        head(fur,shade);ears(fur,"#df91be");
        r("#a295d8",14,24,2,5);r("#a295d8",16,22,3,2);
        chin();r(milk,28,28,4,6);
        if(!happy&&!blink)pair(lemon,20,28,5,6);eyes(28);nose();
        box(lemon,26,19,8,7,2);box(fur,29,18,6,6,1);
        if(idle){star(49,15+twitch,lemon,3);star(52,22,lemon,1)}
        break;
      }
      case "pip": {
        const fur="#a4df54",shade="#4ba552";
        pair(shade,12,46,11,9);pair(fur,13,44,9,8);
        body(fur,shade,"#f4f49a",fur);pair(fur,12,54,9,2);
        head(fur,shade);pair(fur,15,15,12,11);pair(fur,17,13,8,4);
        pair(milk,17,17,8,9);eyes(19,19);
        r("#ecf8a2",15,34,30,4);r("#ecf8a2",18,38,24,4);
        pair(blush,16,29,6,3);pair(shade,26,27,2,2);
        if(wait) r(ink,28,32,4,4);
        else { r(ink,24,34,12,2);pair(ink,22,32,2,3); }
        r(moss,35,14,5,3);flower(34+twitch,12);
        break;
      }
      case "toast": {
        const fur="#ed9b3c",shade="#c56832";
        body(fur,shade);scarf("#3cc8b8","#24838a");
        head(fur,shade);
        pair(fur,12,13,11,14);pair(fur,14,10,6,3);
        pair("#ffb493",14,15,6,9);pair(fur,19,20,5,7);
        r(milk,28,19,4,18);r(milk,26,27,8,10);
        pair(milk,19,25,5,2);chin();eyes(29,20);
        r(ink,27,32,6,3);r(ink,28,35,4,1);r(ink,26,36,8,3);
        if(!wait){r("#ff7680",28,38,4,4+bob);r(berry,29,38,1,2)}
        break;
      }
      case "nori": {
        const fur="#ffa2b9",shade="#e36593";
        box(shade,38,46,14,8,3);box(fur,41,43+flick,11,9-flick,3);
        r("#ffc3d4",49,42+flick,5,6);
        body(fur,shade,"#ffe1dc",fur);
        ctx.save();ctx.translate(lean,bob);
        pair("#de4a76",9,24,10,13);
        pair("#f7547c",6,16+twitch,5,10);pair("#f7547c",10,20+twitch,4,6);
        pair("#ff7898",5,15+twitch,4,5);
        pair("#f7547c",3,27,10,5);pair("#ff7898",2,27,4,4);
        pair("#f7547c",7,34,7,6);pair("#ff7898",5,37,5,4);
        ctx.restore();
        head(fur,shade);
        box("#ffb8c8",14,22,32,18,4);pair("#ffe0df",20,23,4,2);
        pair("#fb748c",15,34,6,3);eyes(29,19);smile();
        pair("#da5985",27,30,1,1);
        break;
      }
      case "boo": {
        const float=Math.round(flick*.75);
        ctx.save();ctx.translate(lean,float);
        box("#bab2fa",15,24,30,26,5);box("#ede8ff",15,24,30,24,5);
        r("#ede8ff",15,41,30,9);r("#bab2fa",15,48,30,2);
        for(let x=15;x<41;x+=11){r("#bab2fa",x,49,8,4);r("#ede8ff",x,47,8,4)}
        pair("#bab2fa",10,37,7,6);pair("#ede8ff",10,35,7,6);
        pair("#ede8ff",8,33,5,5);
        eyes(31,21);pair("#fb9cbb",17,37,5,2);
        if(happy)smile(39);else box(ink,28,36,4,5,1);
        const hat="#755acd", hem="#4c3988";
        r(hem,9,25,42,4);r(hat,11,23,38,4);
        r(hat,18,16,23,9);r(hat,21,12,18,6);
        r(hat,24,9,14,4);r(hat,27,6,14,4);r(hat,38,8,7,4);
        r(hem,42,12,4,3);r(hem,34,11,4,7);
        r(hem,18,18,23,5);r(gold,25,17,8,7);r(hem,27,19,4,3);
        star(45,17+twitch,lemon,3);
        break;
      }
      case "yuki": {
        const fur="#def3ff",shade="#9ecaf1";
        box(shade,36,42,18,12,4);box(fur,42,37+flick,13,14-flick,4);
        r(snow,49,34+flick,6,8);r(snow,52,31+flick,4,7);
        body(fur,shade,snow,snow);scarf(blue,"#354fa8");
        head(fur,shade);ears(fur,"#b498d3");
        pair(snow,10,29,9,4);pair(snow,12,33,9,4);pair(snow,16,37,8,3);
        pair(shade,19,25,6,2);
        chin(snow);eyes(28);nose();
        if((idle && !blink && f<8) || typing || passive){star(10,12+twitch,sky,3);star(5,18,sky,1)}
        break;
      }
      case "button": {
        const fur="#bc7047",shade="#874238";
        body(fur,shade,"#ffd797","#954831");
        pair("#853f2e",22,47,2,4);pair("#eb9b65",21,53,3,1);
        r(moss,21,41,18,4);pair(green,20,42,7,4);
        head(fur,shade);
        pair(shade,11,20,11,10);pair("#ffab84",13,22,6,5);
        box(fur,15,23,30,16,4);
        box("#ffd797",23,32,14,10,3);
        pair("#f68c67",16,34,4,2);eyes(29,20);nose();
        r("#ffc591",11,22,38,3);r(milk,14,24,32,2);
        box(berry,9,14,42,10,3);r(coral,9,16,42,5);
        r(coral,12,12,36,6);r(coral,16,9,28,6);r(coral,22,7,16,4);
        r(milk,15,15,5,5);r(milk,27,10,6,5);r(milk,39,14,5,5);
        r("#ff8c66",20,10,5,2);
        break;
      }
      case "echo": {
        const fur="#ac8be9",shade="#684eab",wing="#7658bd";
        const h=28-flick;
        pair(wing,2,h,4,16);pair(wing,6,h+4,6,14);pair(wing,12,h+8,9,12);
        pair(wing,8,h+14,3,8);pair(wing,16,h+17,3,6);
        pair("#e59aca",5,h+5,3,10);pair("#e59aca",8,h+8,3,10);
        pair("#e59aca",13,h+11,4,7);pair("#e59aca",16,h+16,2,4);
        body(fur,shade,"#e4ccff",shade);
        head(fur,shade);
        pair(fur,12,12,6,12);pair(fur,17,16,5,9);pair(fur,20,19,4,4);
        pair("#fc9cbb",14,15,2,8);pair("#fc9cbb",16,18,3,5);
        r("#ead7ff",28,19,4,3);r("#ead7ff",29,22,2,2);
        pair("#d376ae",16,34,5,2);eyes(28,20);
        if(wait)smile();else{
          r(ink,25,34,10,4);r("#e45d91",28,37,4,2);pair(snow,26,34,2,4);
        }
        break;
      }
      case "pico": {
        const fur="#ffdc49",shade="#ed9d23";
        body(fur,shade);head(fur,shade);
        r(gold,27,14,5,6);r(fur,29,14,4,6);r(fur,32,12,5,4);
        r(fur,25,16,5,4);r(fur,22,14,5,3);
        eyes(28,20);pair("#ff944e",16,34,5,3);
        r("#fa8126",25,33,10,3);r("#d75824",27,36,6,2);
        if(happy)r("#db562f",28,38,4,2);
        ctx.restore();
        box("#cbc4ad",15,41,30,15,5);
        box(snow,15,41,30,13,4);
        for(let i=0;i<3;i++){r(snow,16+i*10,39,8,5);r(snow,18+i*10,37,4,3)}
        r("#e1dccb",21,46,4,4);r("#e1dccb",37,43,3,3);r("#e1dccb",33,50,3,2);
        pair(gold,11,38+twitch,6,7);pair(fur,10,37+twitch,6,6);
        ctx.save();
        break;
      }
      case "bandit": {
        const fur="#9da6b6",shade="#616378",mask="#373748";
        box(mask,36,45,17,9,3);box(fur,44,34+flick,10,16-flick,3);
        r(mask,44,42,10,3);r(mask,41,48,6,6);r(mask,46,32+flick,6,5);
        body(fur,shade,milk,mask);head(fur,shade);
        pair(fur,13,15,10,10);pair(fur,15,13,6,3);pair(mask,15,17,5,6);
        box(fur,16,20,28,14,3);r(milk,14,27,32,11);
        pair(mask,14,29,13,7);pair(mask,18,27,9,10);
        r(fur,28,25,4,10);eyes(29,21,snow);
        box(milk,23,33,14,9,3);nose();
        r(sky,24,45,12,6);r(blue,26,50,8,2);r(sky,21,44,4,8);
        r(ink,33,46,2,2);r(snow,26,49,7,2);pair(mask,20,47,6,4);
        break;
      }
    }
    ctx.restore();
    function paw(x,y) {
      const [edge,fill]=paws[id];
      box(edge,x,y,8,7,2);
      box(fill,x+1,y,6,5,1);
    }
    const mint="#56efa9", cyan="#71e3ee", azure="#8fb5ff";
    if(idle && f>=8 && f<=14) {
      const y=8-(f-8);
      r("#c1c6dc",3,y,6,2);
      for(let j=0;j<4;j++) r("#c1c6dc",6-j,y+2+j,2,1);
      r("#c1c6dc",3,y+6,6,2);
    }
    if(thinking) {
      // Rest one paw on the chin as the three dots bounce in sequence.
      paw(20+Math.sign(flick),38+bob);
      const y=1-poseY+(f>=8?1:0);
      box("#e88827",1,y+1,16,9,3);
      box(lemon,1,y,16,9,3);
      r(gold,6,y+9,4,2);
      r(gold,9,y+12,2,2);
      for(let i=0;i<3;i++){
        const lift=[0,1,2,1,0,0,0,0][(f+8-i*2)%8];
        r(ink,4+i*4,y+4-lift,2,2);
      }
    }
    if(typing) {
      // A pair of staggered downstrokes, with the lit key under each paw.
      box("#30354a",8,50,44,13,2);
      box("#8996af",9,49,42,11,2);
      box("#495169",10,50,40,9,1);
      for(let k=0;k<10;k++){
        r(k===f%10?mint:"#c5d1e5",11+4*k,51,3,2);
        if(k<3 || k>6)r("#e4edff",11+4*k,55,3,2);
      }
      r(mint,23,55,14,2);
      r(mint,44,60,4,1);
      for(let side=0;side<2;side++){
        const strike=[0,2,5,2][(f+side*2)%4];
        const x=(side?32:19)+Math.sign(wave[(f+side*5)%16])*2;
        paw(x,43+strike);
        if(strike===5) r(mint,x+1,54,6,2);
      }
      const y=5+Math.sign(flick);
      ctx.save();
      if(id==="mochi")ctx.translate(-48,0);
      for(let i=0;i<4;i++){
        r(mint,50+i,y+i,2,2);
        r(mint,50+i,y+6-i,2,2);
      }
      if(f%8<5)r(mint,54,y+7,5,2);
      ctx.restore();
    }
    if(passive) {
      // The glass empties, then turns over between loops.
      ctx.save();
      ctx.translate(30,52);
      if(f>=14)ctx.rotate(Math.PI/2);
      for(const y of [-9,7])r(cyan,-7,y,14,2);
      for(let i=0;i<6;i++){
        const w=6-Math.max(0,i-1);
        for(const y of [-7+i,6-i]){
          r("#21435b",-w,y,w*2,1);
          r("#c6f8ff",-w,y,1,1);
          r("#c6f8ff",w-1,y,1,1);
        }
        if(i>=Math.floor(f/2.5))r(cyan,1-w,-7+i,2*w-2,1);
        if(i<Math.floor(f/2.5))r(cyan,1-w,6-i,2*w-2,1);
      }
      r("#c6f8ff",-1,-1,2,2);
      r(cyan,-1,1+f%5,2,1);
      ctx.restore();
      paw(16,48+bob);paw(36,48+bob);
    }
    if(wait) {
      // Wave and look toward the input prompt.
      const lift=[0,2,5,6,4,2,1,0][f%8];
      const [edge,fill]=paws[id];
      r(edge,14,43-lift,8,7+lift);
      r(fill,14,43-lift,6,5+lift);
      paw(11-Math.sign(flick),40-lift);
      const y=2-hop+(lift>=4?0:1);
      box(blue,1,y+1,10,13,3);
      box(azure,1,y,10,13,3);
      r(azure,7,y+12,3,3);
      r(ink,5,y+2,2,5);r(ink,5,y+9,2,2);
      if(lift>=4){r(azure,12,y+1,2,3);r(azure,13,y+6,3,2)}
    }
    if(happy){
      star(5,12+flick,lemon,3);star(54,12-flick,mint,3);
      star(6,54-flick,mint,2);star(54,52+flick,lemon,1);
      for(let i=0;i<4;i++)r(mint,23+i,60+i,3,2);
      for(let i=0;i<8;i++)r(mint,27+i,63-i,3,2);
    }
    ctx.restore();
    return canvas;
  }
  root.PixelPets={pets,draw,width:60,height:68,frames:16,fps:8,states,labels,stateFor};
})(globalThis);

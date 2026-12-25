DISCODEX  /  CONSOLE PETS

Open index.html in a browser to preview all 15 characters offline.
Pick a pet to see all six loops together. Pick a status to see it on every pet.
PNG and GIF downloads follow the selected status. Sheet includes all six.

The rows of each sprite sheet run from top to bottom in this order.

0  idle         Blinks and dozes
1  thinking     Looks up at a thought bubble, paw on chin
2  running      Types with alternating paws
3  waiting      Holds an hourglass as the sand runs down
4  needs-input  Waves beside a blue alert
5  done         Celebrates with a hop, sparkles and a check mark

Each sheet is 960 x 408 px. Read 16 frames per row from left to right.
Cells are 60 x 68 px. Play at 8 fps, 125 ms per frame. Use nearest-neighbor scaling.
The case-insensitive stateFor helper accepts the HUD labels and live agent phases.
Planning maps to thinking, Running tools to running, and Needs input to needs-input.
For the old three-state pack's alert animation, use needs-input in this version.

png/             60 x 68 px idle portraits
png-8x/          480 x 544 px idle portraits
status-png/      480 x 544 px stills for every status
gif/             Transparent 240 x 272 px loops for every status
sheets/          Sprite sheets for each pet
all-pets.png     All 15 idle portraits in a 5 x 3 grid
atlas.json       Portrait coordinates, sheet row order, labels and timing
pets.js          Editable Canvas source with no dependencies

<canvas id="pet" width="60" height="68" style="image-rendering:pixelated;width:240px"></canvas>
<script src="pets.js"></script>
<script>
  const canvas = document.getElementById("pet");
  let frame = 0;
  function paint() { PixelPets.draw(canvas, "sunny", frame++, "Running tools"); }
  paint();
  setInterval(paint, 125);
</script>

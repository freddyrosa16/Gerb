// Animated SVGs rendered from @winkfold/avatars 2.2.0. See faces/NOTICE.
const faces = 'doodles-winking blocks-bright-eyed bloom-chuckle profiles-blue-boater stamps-wink profiles-floppy-dog blocks-wink-swagger doodles-starry-grin profiles-flower-bob bloom-wink profiles-yellow-bow blocks-ecstatic-pop stamps-beaming profiles-tabby-cat doodles-sparkling doodles-beaming doodles-sunglasses pixels-beret stamps-shades profiles-round-frames pixels-headphones blocks-cheeky-bleb doodles-heart-eyes doodles-side-eye blocks-dismayed-towers profiles-bald-moustache doodles-frustrated bloom-peeking stamps-smirk doodles-frowning blocks-bummed-stagger profiles-blue-visor bloom-drowsy stamps-deadpan pixels-ball-cap doodles-gritting-teeth'.split(' ');
const pile = document.querySelector('#pile');
const toss = document.querySelector('#toss');
const motion = matchMedia('(prefers-reduced-motion: reduce)');
const { Body, Bodies, Engine, Composite, Sleeping } = Matter;
let frame, engine, size, count, index = 0;
let pieces = [];

function faceURL(id) {
  return 'faces/' + id + '.svg';
}

function addFace(id, x, y) {
  const square = /^(blocks|stamps)/.test(id);
  const side = size * (id.startsWith('blocks') ? 1.2 : .96);
  const options = { restitution: .45, friction: .45, angle: Math.random() * 1.4 - .7 };
  const body = square
    ? Bodies.rectangle(x, y, side, side, { ...options, chamfer: { radius: side / 9 } })
    : Bodies.circle(x, y, side / 2, options);
  const button = document.createElement('button');
  button.style.width = side + 'px';
  button.setAttribute('aria-label', 'Toss ' + id.replaceAll('-', ' '));
  const image = new Image();
  image.src = faceURL(id);
  image.draggable = false;
  image.alt = '';
  button.append(image);
  pile.append(button);
  Composite.add(engine.world, body);
  pieces.push({ body, button, side });

  let grab, velocity;
  button.onpointerdown = e => {
    button.setPointerCapture(e.pointerId);
    grab = { x: e.clientX, y: e.clientY };
    velocity = { x: 0, y: 0 };
    Body.setStatic(body, true);
  };
  button.onpointermove = e => {
    if (!grab) return;
    const limit = v => Math.max(-22, Math.min(22, v));
    velocity = { x: limit(e.clientX - grab.x), y: limit(e.clientY - grab.y) };
    grab = { x: e.clientX, y: e.clientY };
    Body.setPosition(body, {
      x: Math.max(side / 2, Math.min(pile.clientWidth - side / 2, grab.x)),
      y: Math.max(0, Math.min(pile.clientHeight - side / 2, grab.y)),
    });
    draw();
  };
  button.onlostpointercapture = () => {
    grab = null;
    Body.setStatic(body, false);
    launch(velocity);
  };
  function launch(v) {
    Sleeping.set(body, false);
    Body.setVelocity(body, Math.hypot(v.x, v.y) < 3 ? { x: Math.random() * 12 - 6, y: -19 } : v);
    Body.setAngularVelocity(body, Math.random() * .35 - .175);
    wake();
  }
  button.onkeydown = e => {
    if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      launch({ x: 0, y: 0 });
    }
  };
  return body;
}

function draw() {
  for (const { button, side, body } of pieces) {
    const x = body.position.x - side / 2;
    const y = body.position.y - side / 2;
    button.style.transform = 'translate3d(' + x + 'px,' + y + 'px,0) rotate(' + body.angle + 'rad)';
  }
}

let last;
function wake() {
  if (frame) return;
  last = performance.now();
  frame = requestAnimationFrame(tick);
}
function tick(now) {
  Engine.update(engine, Math.max(1, Math.min(now - last, 1000 / 60)));
  last = now;
  draw();
  frame = pieces.some(p => !p.body.isSleeping && !p.body.isStatic) ? requestAnimationFrame(tick) : null;
}

function resetPile() {
  cancelAnimationFrame(frame);
  frame = null;
  pile.replaceChildren();
  pieces = [];
  if (home.hidden) return;
  engine = Engine.create({ enableSleeping: true });
  const w = pile.clientWidth, h = pile.clientHeight;
  size = Math.min(64, Math.max(38, w / 21), h * .085);
  count = Math.ceil(w / size * 1.75);
  const wall = (x, y, width, height) => Bodies.rectangle(x, y, width, height, { isStatic: true });
  Composite.add(engine.world, [
    wall(w / 2, h + 50 + size * .35, w + 200, 100),
    wall(-50, 0, 100, h * 3), wall(w + 50, 0, 100, h * 3),
  ]);
  const columns = Math.floor(w / (size * 1.23));
  for (let i = 0; i < count; i++) {
    const x = (i % columns + .5) * w / columns;
    const y = h - size * (.6 + Math.floor(i / columns) * 1.3 + Math.random() * .4);
    addFace(faces[i % faces.length], x, y);
  }
  // Let the first few collisions resolve before the page appears.
  for (let i = 0; i < (motion.matches ? 150 : 12); i++) Engine.update(engine, 1000 / 60);
  draw();
  wake();
}

toss.onclick = () => {
  const box = toss.getBoundingClientRect();
  if (pieces.length >= count + 8) {
    const first = pieces.shift();
    first.button.remove();
    Composite.remove(engine.world, first.body);
  }
  const body = addFace(faces[index], box.left + box.width / 2, box.top + box.height / 2);
  Body.setVelocity(body, { x: Math.random() * 14 - 7, y: -9 });
  Body.setAngularVelocity(body, .16);
  wake();
  rotateFace();
};
function rotateFace() {
  index = (index + 1) % faces.length;
  const image = toss.querySelector('img');
  image.src = faceURL(faces[index]);
  if (!motion.matches) image.animate([{ transform: 'scale(.45) rotate(-16deg)' }, { transform: 'scale(1.12)' }, { transform: 'none' }], 360);
}
setInterval(() => {
  if (!motion.matches && !document.hidden && !home.hidden && !toss.matches(':hover,:focus-visible')) rotateFace();
}, 2400);

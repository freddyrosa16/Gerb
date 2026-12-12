const instructions = document.querySelector('#setup');
document.querySelector('#install').onclick = () => instructions.showModal();

const slides = document.querySelectorAll('section img');
const [previous, next] = document.querySelectorAll('section button');
let current = 0;

function move(step) {
  slides[current].hidden = true;
  current = (current + step + slides.length) % slides.length;
  slides[current].hidden = false;
}

previous.onclick = () => move(-1);
next.onclick = () => move(1);
document.addEventListener('keydown', event => {
  if (instructions.open || event.metaKey || event.ctrlKey || event.altKey) return;
  if (event.key === 'ArrowLeft') move(-1);
  if (event.key === 'ArrowRight') move(1);
});

// Each catch adds a point to a new constellation.
const game = document.querySelector('#game');
const star = document.querySelector('#star');
const again = document.querySelector('#again');
const score = game.querySelector('output');
const trail = game.querySelector('polyline');
const points = [];

function placeStar() {
  // Visit each part of the board once, with a little variation each round.
  const cell = (points.length * 5 + 4) % 9;
  const offset = () => 12 + Math.random() * 10;
  const x = (cell % 3) * 33 + offset();
  const y = Math.floor(cell / 3) * 33 + offset();
  star.style.left = x + '%';
  star.style.top = y + '%';
  star.style.filter = 'hue-rotate(' + points.length * 43 + 'deg)';
  score.textContent = points.length + ' of 9 stars';
}

function startGame() {
  points.length = 0;
  trail.removeAttribute('points');
  again.hidden = true;
  star.hidden = false;
  placeStar();
  star.focus();
}

document.querySelector('#bored').onclick = () => {
  game.showModal();
  startGame();
};
again.onclick = startGame;
star.onclick = () => {
  points.push([parseFloat(star.style.left), parseFloat(star.style.top)]);
  trail.setAttribute('points', points.join(' '));
  if (points.length < 9) {
    placeStar();
  } else {
    score.textContent = 'All 9 caught! Your constellation is complete.';
    star.hidden = true;
    again.hidden = false;
    again.focus();
  }
};

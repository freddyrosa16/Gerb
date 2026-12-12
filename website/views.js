const home = document.querySelector('#home');
const theme = document.querySelector('#theme');
function changeView() {
  const active = ['#about', '#fun'].includes(location.hash) ? location.hash : '#home';
  for (const page of document.querySelectorAll('main')) page.hidden = '#' + page.id !== active;
  document.querySelectorAll('dialog[open]').forEach(dialog => dialog.close());
  document.body.dataset.view = active.slice(1);
  document.title = active === '#fun' ? 'Gerb | fun' : 'Gerb — A native AI agent for Mac';
  window.scrollTo(0, 0);
  resetPile();
}
window.addEventListener('hashchange', changeView);
window.addEventListener('resize', resetPile);
changeView();

theme.onclick = () => {
  const light = home.classList.toggle('light');
  theme.setAttribute('aria-label', light ? 'Switch to dark mode' : 'Switch to light mode');
};
document.addEventListener('keydown', event => {
  if (event.metaKey || event.altKey || event.ctrlKey || document.querySelector('dialog[open]')) return;
  if (!home.hidden && event.key.toLowerCase() === 'd') theme.click();
  if (location.hash === '#fun' && event.key === 'Escape') location.hash = 'about';
});

function updateClock() {
  const now = new Date();
  const clock = document.querySelector('time');
  clock.dateTime = now.toISOString();
  clock.textContent = now.toLocaleTimeString('en-GB', {
    timeZone: 'America/Puerto_Rico', hour: '2-digit', minute: '2-digit',
  }) + ' AST in Puerto Rico';
  document.querySelector('footer svg').style.rotate = (now.getMinutes() * 6) + 'deg';
}
updateClock();
setInterval(updateClock, 10000);

for (const object of document.querySelectorAll('#fun .photo')) {
  object.onpointermove = e => {
    const box = object.getBoundingClientRect();
    const x = (e.clientX - box.left) / box.width - .5;
    object.style.transform = 'scale(1.3) rotate(' + x * 60 + 'deg)';
  };
  object.onpointerleave = () => { object.style.transform = ''; };
}

// Roll each letter into place in sequence when a link is hovered.
for (const link of document.querySelectorAll('.links a, #about h1 a')) {
  link.setAttribute("aria-label", link.textContent);
  const letters = [...link.textContent].map(letter => {
    const span = document.createElement('span');
    span.textContent = letter;
    span.style.display = 'inline-block';
    return span;
  });
  link.replaceChildren(...letters);
  link.onpointerenter = () => {
    if (motion.matches) return;
    letters.forEach((letter, i) => letter.animate([
      { transform: 'translateY(0)' },
      { transform: 'translateY(-4px)', offset: .38 },
      { transform: 'translateY(0)' },
    ], { duration: 300, delay: i * 23 }));
  };
}

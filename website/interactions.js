const home = document.querySelector('#home');
const theme = document.querySelector('#theme');
const menu = document.querySelector('#menu');
const navigation = document.querySelector('#navigation');
const actions = document.querySelector('.actions');
const statusLine = actions.querySelector('[role=status]');
const github = document.querySelector('.github');

function setMenu(open) {
  navigation.classList.toggle('open', open);
  menu.setAttribute('aria-expanded', String(open));
  menu.setAttribute('aria-label', (open ? 'Close' : 'Open') + ' navigation menu');
}
menu.onclick = () => setMenu(!navigation.classList.contains('open'));
document.addEventListener('click', event => {
  if (!menu.contains(event.target)) setMenu(false);
});
document.addEventListener('focusin', event => {
  if (event.target !== menu && !navigation.contains(event.target)) setMenu(false);
});
menu.onkeydown = event => {
  if (event.key === 'Tab' && !event.shiftKey && navigation.classList.contains('open')) {
    event.preventDefault();
    navigation.firstElementChild.focus();
  }
};
window.matchMedia('(max-width: 740px)').onchange = () => setMenu(false);

function applyTheme(light) {
  home.classList.toggle('light', light);
  theme.setAttribute('aria-label', light ? 'Switch to dark mode' : 'Switch to light mode');
}
try {
  applyTheme(localStorage.getItem('gerb-theme') === 'light');
} catch { /* Private browsing may disable storage. */ }
theme.onclick = () => {
  const light = !home.classList.contains('light');
  applyTheme(light);
  try {
    localStorage.setItem('gerb-theme', light ? 'light' : 'dark');
  } catch { /* The switch still works for this page. */ }
};
document.addEventListener('keydown', event => {
  if (document.querySelector('dialog[open]') || event.metaKey || event.ctrlKey || event.altKey) return;
  if (event.key.toLowerCase() === 'd' && !event.repeat) theme.click();
  if (event.key === 'Escape' && navigation.classList.contains('open')) {
    setMenu(false);
    menu.focus();
  }
});

let feedbackTimer;
actions.querySelector('a').onclick = () => {
  clearTimeout(feedbackTimer);
  actions.classList.add('started');
  github.classList.add('suggest');
  statusLine.textContent = 'Download started';
  feedbackTimer = setTimeout(() => {
    actions.classList.remove('started');
    github.classList.remove('suggest');
    statusLine.textContent = '';
  }, 2600);
};

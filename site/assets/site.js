const menu = document.querySelector('#navigation');
const toggle = document.querySelector('.toggle');

function setMenu(open) {
  menu.classList.toggle('collapsed', !open);
  toggle.setAttribute('aria-expanded', String(open));
}
toggle.hidden = false;
setMenu(false);
toggle.addEventListener('click', () => setMenu(menu.classList.contains('collapsed')));
menu.addEventListener('click', () => setMenu(false));
document.addEventListener('keydown', event => {
  if (event.key === 'Escape' && toggle.getAttribute('aria-expanded') === 'true') {
    setMenu(false);
    toggle.focus();
  }
});

for (const box of document.querySelectorAll('.codebox')) {
  const code = box.querySelector('code');
  const button = document.createElement('button');
  button.innerHTML = '<svg class="icon" aria-hidden="true"><use href="#copy"/></svg><span aria-live="polite">Copy</span>';
  const label = button.querySelector('span');
  let timer;
  button.addEventListener('click', async () => {
    try {
      await navigator.clipboard.writeText(code.textContent);
      label.textContent = 'Copied';
    } catch {
      const range = document.createRange();
      range.selectNodeContents(code);
      const selection = window.getSelection();
      selection.removeAllRanges();
      selection.addRange(range);
      label.textContent = 'Selected';
    }
    clearTimeout(timer);
    timer = setTimeout(() => { label.textContent = 'Copy'; }, 1800);
  });
  box.querySelector('.bar').append(button);
}

const score = document.querySelector('.score');
if (score) bindScore(score);

// One pass through the diagram. The widths illustrate order, not measured time.
function bindScore(score) {
  const play = document.querySelector('.play');
  const title = play.querySelector('span');
  const icon = play.querySelector('path');
  const cursor = score.querySelector('.cursor');
  const caption = document.querySelector('#explanation');
  const overview = caption.textContent;
  const measures = [...score.querySelectorAll('.measure')];
  const steps = [
    'A uses one CPU and one I/O slot to check out its worktree and run a command. B waits in the queue.',
    'A keeps its checkout but releases both slots for a mock model wait. B uses them to run and finish.',
    'The wait ends. A reclaims both slots, removes its worktree and leaves its logs on disk.',
  ];
  const motion = matchMedia('(prefers-reduced-motion: no-preference)');
  const duration = 10500;
  let position = 0;
  let current = -1;
  let frame;
  let start;

  function show(progress) {
    position = progress;
    const track = cursor.parentElement;
    const active = progress === 1 ? -1 : measures.findIndex(measure =>
      (measure.offsetLeft + measure.offsetWidth) / track.clientWidth > progress
    );
    cursor.hidden = active === -1 || !motion.matches;
    cursor.style.left = progress * 100 + '%';
    if (active === current) return;
    current = active;
    measures.forEach((measure, i) => {
      measure.classList.toggle('current', i === active);
      measure.querySelector('button').setAttribute('aria-pressed', String(i === active));
    });
    caption.textContent = steps[active] || overview;
  }

  function pause() {
    cancelAnimationFrame(frame);
    frame = null;
    icon.setAttribute('d', 'M6 3v18l14-9z');
    title.textContent = position === 1 ? 'Replay example' : 'Resume example';
  }

  function tick(now) {
    show(Math.min(1, Math.max(0, (now - start) / duration)));
    if (position === 1) pause();
    else frame = requestAnimationFrame(tick);
  }

  measures.forEach((measure, i) => {
    const select = document.createElement('button');
    select.setAttribute('aria-label', 'Step ' + (i + 1) + '. ' + steps[i]);
    select.setAttribute('aria-pressed', 'false');
    select.addEventListener('click', () => {
      show((measure.offsetLeft + 1) / measure.parentElement.clientWidth);
      pause();
    });
    measure.append(select);
  });
  play.hidden = false;
  play.addEventListener('click', () => {
    if (frame != null) return pause();
    if (position === 1) position = 0;
    icon.setAttribute('d', 'M5 3h5v18H5zM14 3h5v18h-5z');
    title.textContent = 'Pause example';
    start = performance.now() - position * duration;
    frame = requestAnimationFrame(tick);
  });
  document.addEventListener('visibilitychange', () => {
    if (document.hidden && frame != null) pause();
  });
}

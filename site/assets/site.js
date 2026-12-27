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

(function (code) {
  const box = document.querySelector('input[autocomplete=one-time-code],input[type=tel],input[type=number],input[type=text]');
  if (!box) return;
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(box, code);
  box.dispatchEvent(new Event('input', { bubbles: true }));
  box.dispatchEvent(new Event('change', { bubbles: true }));
  const btn = [...document.querySelectorAll('button')].find(b => /verify|submit|continue|confirm|next/i.test(b.textContent || ''));
  if (btn) setTimeout(() => btn.click(), 250);
})

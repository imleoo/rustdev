// 复制按钮：只做这一件事，没有任何统计或外部请求。
document.querySelectorAll('[data-copy]').forEach((b) => {
  b.addEventListener('click', async () => {
    const old = b.textContent;
    try {
      await navigator.clipboard.writeText(b.dataset.copy);
      b.textContent = b.dataset.done || 'Copied';
    } catch {
      b.textContent = '×';
    }
    setTimeout(() => (b.textContent = old), 1500);
  });
});

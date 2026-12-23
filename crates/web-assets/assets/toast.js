(function () {
  var toasts = document.querySelectorAll('.toast');
  toasts.forEach(function (el) {
    var btn = el.querySelector('.toast-close');
    if (btn) {
      btn.addEventListener('click', function () {
        el.remove();
      });
    }
    setTimeout(function () {
      if (el.parentNode) {
        el.remove();
      }
    }, 5000);
  });
})();

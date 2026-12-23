(function () {
  function initTabs() {
    var tabs = document.querySelectorAll('[data-voter-tab]');
    var panels = document.querySelectorAll('[data-voter-panel]');
    if (!tabs.length || !panels.length) return;

    function activate(target) {
      tabs.forEach(function (tab) {
        var active = tab.getAttribute('data-voter-tab') === target;
        tab.setAttribute('aria-selected', active ? 'true' : 'false');
        tab.classList.toggle('is-active', active);
      });
      panels.forEach(function (panel) {
        panel.hidden = panel.getAttribute('data-voter-panel') !== target;
      });
    }

    tabs.forEach(function (tab) {
      tab.addEventListener('click', function () {
        activate(tab.getAttribute('data-voter-tab'));
      });
    });

    activate(tabs[0].getAttribute('data-voter-tab'));
  }

  function initWorkbookInput() {
    var input = document.querySelector('[data-workbook-input]');
    var btn = document.querySelector('[data-preview-btn]');
    var info = document.querySelector('[data-file-info]');
    if (!input || !btn) return;

    function sync() {
      var file = input.files && input.files[0];
      btn.disabled = !file;
      if (info) {
        if (file) {
          var kb = Math.max(1, Math.round(file.size / 1024));
          info.textContent = file.name + ' (' + kb + ' KB)';
        } else {
          info.textContent = 'No file chosen (.xlsx)';
        }
      }
    }

    input.addEventListener('change', sync);
    sync();
  }

  document.addEventListener('DOMContentLoaded', function () {
    initTabs();
    initWorkbookInput();
  });
})();

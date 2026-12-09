export function Toolbar() {
  return (
    <div class="toolbar">
      <button class="nav-btn" aria-label="Back">
        <svg width="14" height="14" viewBox="0 0 14 14" fill="none">
          <path d="M9 2L4 7l5 5" stroke="currentColor" stroke-width="1.5" />
        </svg>
      </button>
      <button class="nav-btn" aria-label="Forward">
        <svg width="14" height="14" viewBox="0 0 14 14" fill="none">
          <path d="M5 2l5 5-5 5" stroke="currentColor" stroke-width="1.5" />
        </svg>
      </button>
      <button class="nav-btn" aria-label="Reload">
        <svg width="14" height="14" viewBox="0 0 14 14" fill="none">
          <path d="M12 7a5 5 0 1 1-1.5-3.5M12 1.5v3h-3" stroke="currentColor" stroke-width="1.5" />
        </svg>
      </button>
      <input class="address" type="text" placeholder="Search or enter address" spellcheck={false} />
    </div>
  );
}
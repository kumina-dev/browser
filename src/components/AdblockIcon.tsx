/** Ad blocking's icon: a shield, drawn in the current text color. */
export function AdblockIcon({ size = 16 }: { size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      stroke-width="1.5"
      stroke-linejoin="round"
      aria-hidden="true"
    >
      <path d="M8 1.5 2.75 3.5v4c0 3.2 2.2 5.9 5.25 7 3.05-1.1 5.25-3.8 5.25-7v-4z" />
      <path d="m5.5 8 1.75 1.75L10.75 6.25" stroke-linecap="round" />
    </svg>
  );
}

/** The mark: a terminal that runs so fast that it leans. Its dark part has the colour of the text beside it. */
export function Logo({ className }: { className?: string }) {
  return (
    <svg viewBox="-7 17 111 66" className={className} aria-hidden="true">
      <g transform="skewX(-14)" fill="none" stroke="#f2591f" strokeLinecap="round" strokeLinejoin="round">
        <path d="M46 33h64v39a10 10 0 0 1-10 10H56a10 10 0 0 1-10-10z" fill="currentColor" stroke="none" />
        <path d="M46 34v-6a10 10 0 0 1 10-10h44a10 10 0 0 1 10 10v6z" fill="#f2591f" stroke="none" />
        <path d="M22 32h13M11 50h24M28 68h7" strokeWidth="9" />
        <path d="M62 46l12 11-12 11M82 69h13" strokeWidth="8" />
      </g>
    </svg>
  );
}

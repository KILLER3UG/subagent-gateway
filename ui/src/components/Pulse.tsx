// The gateway's mark at work: nine tiles standing on their corner. They ripple
// out from the middle while the model thinks, and sweep across while a tool runs.
const TILES = [0, 1, 2].flatMap((row) =>
  [0, 1, 2].map((column) => ({
    x: 4.4 + column * 5.4,
    y: 4.4 + row * 5.4,
    ripple: Math.abs(row - 1) + Math.abs(column - 1),
    sweep: column - row + 2,
  })),
);

export default function Pulse({ busy, size = 22 }: { busy: "thinking" | "tool"; size?: number }) {
  return (
    <svg className={`pulse pulse-${busy}`} width={size} height={size} viewBox="0 0 24 24" fill="currentColor" aria-hidden>
      <g transform="rotate(45 12 12)">
        {TILES.map(({ x, y, ripple, sweep }) => (
          <rect
            key={`${x} ${y}`}
            x={x}
            y={y}
            width="4.4"
            height="4.4"
            rx="1.2"
            style={{ animationDelay: `${(busy === "tool" ? sweep * 0.13 : ripple * 0.24) - 2}s` }}
          />
        ))}
      </g>
    </svg>
  );
}

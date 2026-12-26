export type DiffLine = { sign?: "+" | "-"; line?: number; text?: string; gap?: boolean };

/** The lines of a text that differ from an earlier one, each with what stood
 *  there, and what is gone before other lines. Lines are numbered from 1. */
export function edits(before: string, after: string) {
  const came = new Map<number, string | undefined>();
  const gone = new Map<number, string[]>();
  let left: string[] = [];
  // The line that follows what is gone. Lines before it are the same or came.
  let next = 1;
  let shift = 0;
  const flush = () => {
    if (left.length) gone.set(next, left);
    left = [];
  };
  for (const l of diff(before, after)) {
    if (l.gap) flush();
    else if (l.sign === "-") {
      if (!left.length) next = l.line! + shift;
      left.push(l.text!);
      shift--;
    } else {
      // The first that came take the place of the first that went.
      came.set(l.line!, left.shift());
      next = l.line! + 1;
      shift++;
    }
  }
  flush();
  return { came, gone };
}

/** Lines removed and added, with a gap where unchanged lines are skipped. */
export function diff(before: string, after: string): DiffLine[] {
  const a = before.split("\n");
  const b = after.split("\n");
  let head = 0;
  while (head < a.length && head < b.length && a[head] === b[head]) head++;
  let tail = 0;
  while (tail < Math.min(a.length, b.length) - head && a[a.length - 1 - tail] === b[b.length - 1 - tail]) tail++;
  const n = a.length - tail - head;
  const m = b.length - tail - head;
  const out: DiffLine[] = [];
  const gone = (i: number) => out.push({ sign: "-", line: i + 1, text: a[i].replace(/\r$/, "") });
  const came = (j: number) => out.push({ sign: "+", line: j + 1, text: b[j].replace(/\r$/, "") });
  // A complete rewrite would need a very large table. List both sides.
  if (n * m > 4_000_000) {
    for (let i = 0; i < n; i++) gone(head + i);
    for (let j = 0; j < m; j++) came(head + j);
    return out;
  }
  const width = m + 1;
  const best = new Uint32Array((n + 1) * width);
  for (let i = n - 1; i >= 0; i--)
    for (let j = m - 1; j >= 0; j--)
      best[i * width + j] =
        a[head + i] === b[head + j]
          ? best[(i + 1) * width + j + 1] + 1
          : Math.max(best[(i + 1) * width + j], best[i * width + j + 1]);
  let i = 0;
  let j = 0;
  let skipped = false;
  while (i < n || j < m) {
    if (i < n && j < m && a[head + i] === b[head + j]) {
      skipped = out.length > 0;
      i++;
      j++;
      continue;
    }
    if (skipped) out.push({ gap: true });
    skipped = false;
    if (i < n && (j === m || best[(i + 1) * width + j] >= best[i * width + j + 1])) gone(head + i++);
    else came(head + j++);
  }
  return out;
}

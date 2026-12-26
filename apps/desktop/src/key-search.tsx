import { useMemo, useState } from "react";
import type { KeyGridQuery } from "../../../packages/contracts/src/index";
import { keySearchBatches } from "./key-read";
import { escapedKey } from "./key-bytes";
import { Icon } from "./icons";

// Build MATCH from literal bytes, including any glob metacharacters in a namespace.
function literalPattern(value: number[], prefix = false) {
  const pattern = prefix ? [] : [42];
  for (const b of value) {
    if ([42, 63, 91, 93, 92].includes(b)) pattern.push(92);
    pattern.push(b);
  }
  pattern.push(42);
  return pattern;
}

// Escape only after locating delimiters, so literal backslashes and binary keys
// keep their byte identity. A scan result is one batch, never a global count.
function parts(key: number[]) {
  const result: number[][] = [];
  for (let i = 1; i < Math.min(128, key.length - 1) && result.length < 2; i++) {
    if (key[i] === 58) result.push(key.slice(0, i + 1));
  }
  return result;
}

export function keyGroups(keys: number[][], order: number[]) {
  // When the second segment is a unique ID, group the namespace instead.
  // Avoid showing both a parent and a child with overlapping counts.
  const segments = keys.map(key => parts(key).map(escapedKey));
  const counts = new Map<string, number>(), parents = new Set<string>();
  for (const [first, second] of segments) {
    if (second) {
      const n = (counts.get(second) ?? 0) + 1;
      counts.set(second, n);
      if (n > 1) parents.add(first);
    }
  }
  const buckets = new Map<string, number[]>();
  for (const index of order) {
    const [first, second] = segments[index];
    const prefix = (parents.has(first) ? second : first) ?? "";
    const members = buckets.get(prefix) ?? [];
    members.push(index);
    buckets.set(prefix, members);
  }
  const groups = [], other = new Set<number>();
  for (const [prefix, indices] of buckets) {
    if (prefix && indices.length > 1) groups.push({ prefix, indices });
    else for (const index of indices) other.add(index);
  }
  if (other.size) groups.push({ prefix:"", indices:order.filter(index => other.has(index)) });
  return groups;
}

function prefixes(keys: number[][]) {
  const groups = new Map<string, { label: string; pattern: number[]; count: number }>();
  for (const key of keys) {
    for (const part of parts(key)) {
      const label = escapedKey(part);
      const group = groups.get(label) ?? { label, pattern: literalPattern(part, true), count: 0 };
      group.count++;
      groups.set(label, group);
    }
  }
  return [...groups.values()].filter(group => group.count > 1 && group.count < keys.length)
    .sort((a, b) => a.label.localeCompare(b.label));
}

export function KeySearch({ keys, disabled, submit }: {
  keys: number[][]; disabled: boolean; submit: (query: KeyGridQuery) => void;
}) {
  const [term, setTerm] = useState("");
  const groups = useMemo(() => prefixes(keys), [keys]);
  const pattern = literalPattern([...new TextEncoder().encode(term)]);
  const invalid = pattern.length > 4096;
  function search(value: number[]) {
    submit({ pattern: value, exact: null });
    setTerm("");
  }
  return <>
    <form className="kb-search" role="search" onSubmit={event => {
      event.preventDefault();
      if (term && !disabled && !invalid) search(pattern);
    }}>
      <label><Icon name="search"/><input type="search" aria-label="Key name contains" placeholder="Find keys…"
        maxLength={4096} spellCheck={false} value={term} onChange={event => setTerm(event.target.value)} disabled={disabled}/></label>
      <button className="kb-button" disabled={!term || disabled || invalid} title={"Search up to " + keySearchBatches + " batches, stopping at the first match"}>Search</button>
    </form>
    {invalid && <small role="alert">Use a shorter search. MATCH allows 4,096 bytes.</small>}
    {!!groups.length && <select className="kb-prefix" aria-label="Scan by prefix" disabled={disabled}
      title={"Search up to " + keySearchBatches + " batches by prefix. Counts refer to this batch only."} value=""
      onChange={event => { if (event.target.value) search(groups[Number(event.target.value)].pattern); }}>
      <option value="" disabled>Scan by prefix…</option>
      {groups.map(({ label, count }, i) => <option key={label} value={i}>{label} ({count} in batch)</option>)}
    </select>}
  </>;
}

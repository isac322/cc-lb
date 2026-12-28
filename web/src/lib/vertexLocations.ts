/** Reads an ordered, comma- or space-separated list of Vertex locations. */
export function parseLocationList(text: string): string[] {
  return text.split(/[\s,]+/).filter(Boolean);
}

export function formatLocationList(
  locations: readonly string[] | null | undefined,
): string {
  return (locations ?? []).join(', ');
}

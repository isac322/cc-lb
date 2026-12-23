-- Ordered Vertex locations allowed after the primary, as a JSON text array.
ALTER TABLE upstream_spec_v1 ADD COLUMN vertex_fallback_locations TEXT NOT NULL DEFAULT '[]'
CHECK (
  vertex_fallback_locations = '[]'
  OR (
    vertex_express IS 0
    AND base_url IS NULL
    AND json_valid(vertex_fallback_locations)
    AND json_type(vertex_fallback_locations) = 'array'
    AND json_array_length(vertex_fallback_locations) <= 8
  )
);

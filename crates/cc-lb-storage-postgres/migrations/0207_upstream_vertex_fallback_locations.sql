SET LOCAL lock_timeout = '1s';

-- Ordered Vertex locations allowed after the primary.
ALTER TABLE upstream_spec_v1
  ADD COLUMN IF NOT EXISTS vertex_fallback_locations TEXT[] NOT NULL DEFAULT ARRAY[]::TEXT[];

ALTER TABLE upstream_spec_v1 DROP CONSTRAINT IF EXISTS upstream_spec_v1_vertex_fallback_locations_check;
ALTER TABLE upstream_spec_v1 ADD CONSTRAINT upstream_spec_v1_vertex_fallback_locations_check CHECK (
  cardinality(vertex_fallback_locations) = 0
  OR (
    vertex_express IS FALSE
    AND base_url IS NULL
    AND cardinality(vertex_fallback_locations) <= 8
    AND array_position(vertex_fallback_locations, NULL) IS NULL
  )
);

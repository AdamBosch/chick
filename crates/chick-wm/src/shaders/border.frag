// Draws a frame with rounded corners, and nothing in the middle.

#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif

uniform vec2 size;
uniform float alpha;
varying vec2 v_coords;

#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

uniform vec4 color;
uniform float width;
uniform float radius;

float inside(vec2 offset, vec2 middle, float radius) {
    vec2 corner = offset - middle + radius;
    float distance = length(max(corner, 0.0)) + min(max(corner.x, corner.y), 0.0) - radius;
    return clamp(0.5 - distance, 0.0, 1.0);
}

void main() {
    vec2 middle = size / 2.0;
    vec2 offset = abs(v_coords * size - middle);
    // Reaches a bit below the window, or a line would show between them.
    float inner = width + 0.5 * step(0.01, radius);
    float hole = inside(offset, middle - inner, max(radius - inner, 0.0));
    vec4 result = color * alpha * inside(offset, middle, radius) * (1.0 - hole);

#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        result = vec4(0.0, 0.2, 0.0, 0.2) + result * 0.8;
#endif

    gl_FragColor = result;
}

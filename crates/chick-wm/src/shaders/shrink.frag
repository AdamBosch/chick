// Draws something at half its size, and blurs it a bit. The first half of the "dual
// filter" by Marius Bjørge, which blurs far with few samples.

//_DEFINES_

#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif

#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif

#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif

uniform float alpha;
varying vec2 v_coords;

#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

// The distance between samples, as a part of the texture.
uniform vec2 spread;
uniform vec2 half_pixel;

vec3 look(float x, float y) {
    vec2 place = v_coords + vec2(x, y) * spread;
    // The texture would repeat at its edges.
    return texture2D(tex, clamp(place, half_pixel, 1.0 - half_pixel)).rgb;
}

void main() {
    vec3 sum = look(0.0, 0.0) * 4.0;
    sum += look(-1.0, -1.0) + look(1.0, -1.0) + look(-1.0, 1.0) + look(1.0, 1.0);
    gl_FragColor = vec4(sum / 8.0, 1.0) * alpha;
}

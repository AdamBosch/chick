// Draws a texture, but only inside of a rectangle with rounded corners.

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

// From the position in the framebuffer to the one on the output.
uniform vec3 to_x;
uniform vec3 to_y;
uniform vec4 rect;
uniform float radius;

void main() {
    vec4 color = texture2D(tex, v_coords);
#if defined(NO_ALPHA)
    color.a = 1.0;
#endif

    vec3 here = vec3(gl_FragCoord.xy, 1.0);
    vec2 middle = rect.zw / 2.0;
    vec2 offset = abs(vec2(dot(to_x, here), dot(to_y, here)) - rect.xy - middle);
    vec2 corner = offset - middle + radius;
    float distance = length(max(corner, 0.0)) + min(max(corner.x, corner.y), 0.0) - radius;
    color *= alpha * clamp(0.5 - distance, 0.0, 1.0);

#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
#endif

    gl_FragColor = color;
}

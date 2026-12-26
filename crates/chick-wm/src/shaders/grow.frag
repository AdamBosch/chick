// Draws something at twice its size, and blurs it a bit. The second half of the "dual
// filter". The last step also changes the colours.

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

uniform float brightness;
uniform float contrast;
uniform float saturation;
uniform float noise;

void main() {
    vec3 sum = look(-1.0, 0.0) + look(1.0, 0.0) + look(0.0, -1.0) + look(0.0, 1.0);
    sum += 2.0 * (look(-0.5, -0.5) + look(0.5, -0.5) + look(-0.5, 0.5) + look(0.5, 0.5));
    vec3 color = sum / 12.0;

    float grey = dot(color, vec3(0.2126, 0.7152, 0.0722));
    color = mix(vec3(grey), color, saturation);
    color = (color - 0.5) * contrast + 0.5;
    color *= brightness;
    // Hides the steps between similar colours. Not made with `sin`, which gives nothing
    // useful for large numbers on some GPUs.
    float random = fract(52.9829189 * fract(dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715))));
    color += (random - 0.5) * noise;
    gl_FragColor = vec4(clamp(color, 0.0, 1.0), 1.0) * alpha;
}

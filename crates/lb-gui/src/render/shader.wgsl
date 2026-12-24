// One pipeline for everything: instanced quads whose `kind` picks the fragment path.
// Colours are sRGB values blended in sRGB space (non-sRGB target), premultiplied alpha.
// Text is the exception: its coverage is corrected so the blend gives the luminance of a
// linear-light mix (see text_alpha and render/color.rs, which mirrors it on the CPU).

struct Globals {
    size: vec2<f32>,
    // Legacy sRGB text: coverage exponent for light-on-dark (x) and dark-on-light (y).
    gamma: vec2<f32>,
    // x: 1 = linear-light text, 0 = legacy; y/z: contrast for dark/light text; w: 1 = the
    // target is Display P3 (convert every sRGB colour on output).
    text: vec4<f32>,
    // Background assumed under glyphs that don't carry their own (sRGB, already the frame's
    // clear colour).
    text_bg: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var tmask: texture_2d<f32>;
@group(0) @binding(2) var tcolor: texture_2d<f32>;
@group(0) @binding(3) var timage: texture_2d<f32>;
@group(0) @binding(4) var simage: sampler;

struct VIn {
    @builtin(vertex_index) vi: u32,
    @location(0) rect: vec4<f32>,
    @location(1) uv: vec4<f32>,
    @location(2) color: vec4<f32>,
    @location(3) p: vec4<f32>,
    @location(4) clip: vec4<f32>,
};

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) px: vec2<f32>,
    @location(1) tc: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) @interpolate(flat) rect: vec4<f32>,
    @location(4) @interpolate(flat) p: vec4<f32>,
    @location(5) @interpolate(flat) clip: vec4<f32>,
    @location(6) @interpolate(flat) seg: vec4<f32>,
};

const FILL: u32 = 0u;
const BORDER: u32 = 1u;
const SHADOW: u32 = 2u;
const MASK: u32 = 3u;
const COLOR: u32 = 4u;
const CURL: u32 = 5u;
const LINE: u32 = 6u;
const IMAGE: u32 = 7u;

@vertex
fn vs(v: VIn) -> VOut {
    var o: VOut;
    let corner = vec2<f32>(f32(v.vi & 1u), f32(v.vi >> 1u));
    let kind = u32(v.p.z);
    var r = v.rect;
    var base = v.rect;
    if (kind == SHADOW) {
        // It falls a little below what casts it.
        let e = v.p.y * 1.5;
        base.y += v.p.y * 0.25;
        r = vec4<f32>(base.x - e, base.y - e, base.z + 2.0 * e, base.w + 2.0 * e);
    }
    let px = r.xy + corner * r.zw;
    o.px = px;
    o.tc = v.uv.xy + corner * v.uv.zw;
    o.pos = vec4<f32>(px.x / g.size.x * 2.0 - 1.0, 1.0 - px.y / g.size.y * 2.0, 0.0, 1.0);
    o.color = vec4<f32>(out_rgb(v.color.rgb), v.color.a);
    o.rect = base;
    o.p = v.p;
    o.clip = v.clip;
    o.seg = v.uv;
    return o;
}

fn sd_round_rect(p: vec2<f32>, half: vec2<f32>, r: f32) -> f32 {
    let q = abs(p) - half + vec2<f32>(r, r);
    return length(max(q, vec2<f32>(0.0, 0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn sd_segment(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let h = clamp(dot(pa, ba) / max(dot(ba, ba), 1e-6), 0.0, 1.0);
    return length(pa - ba * h);
}

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn to_lin(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn to_enc1(c: f32) -> f32 {
    return select(1.055 * pow(max(c, 0.0), 1.0 / 2.4) - 0.055, c * 12.92, c <= 0.0031308);
}

fn to_enc(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(to_enc1(c.r), to_enc1(c.g), to_enc1(c.b));
}

// sRGB-encoded colour as Display P3-encoded (same transfer, linear 3x3; greys unchanged).
fn srgb_to_p3(c: vec3<f32>) -> vec3<f32> {
    let l = to_lin(c);
    let p = vec3<f32>(
        dot(l, vec3<f32>(0.8224621, 0.177538, 0.0)),
        dot(l, vec3<f32>(0.0331942, 0.9668058, 0.0)),
        dot(l, vec3<f32>(0.0170827, 0.0723974, 0.9105199)),
    );
    return to_enc(clamp(p, vec3<f32>(0.0), vec3<f32>(1.0)));
}

fn out_rgb(c: vec3<f32>) -> vec3<f32> {
    if (g.text.w > 0.5) {
        return srgb_to_p3(c);
    }
    return c;
}

// Premultiplied colour (textures) to the output space.
fn out_pm(c: vec4<f32>) -> vec4<f32> {
    if (g.text.w > 0.5 && c.a > 0.0) {
        return vec4<f32>(srgb_to_p3(c.rgb / c.a) * c.a, c.a);
    }
    return c;
}

fn unpack_bg(p: f32) -> vec3<f32> {
    let v = u32(p + 0.5) - 1u;
    return vec3<f32>(f32((v >> 16u) & 255u), f32((v >> 8u) & 255u), f32(v & 255u)) / 255.0;
}

// Alpha for glyph coverage `cov` of sRGB `fg` over `bg`, such that the hardware's encoded-space
// blend reproduces the luminance of the linear-light mix (with contrast enhancement: dark text
// is lifted more, since linear blending thins it).
fn text_alpha(cov: f32, fg: vec3<f32>, bg: vec3<f32>) -> f32 {
    // Luminance weights of the output primaries (BT.709, or Display P3).
    var w3 = vec3<f32>(0.2126, 0.7152, 0.0722);
    if (g.text.w > 0.5) {
        w3 = vec3<f32>(0.2289746, 0.6917385, 0.0792869);
    }
    let fl = dot(to_lin(fg), w3);
    let bl = dot(to_lin(bg), w3);
    let fe = to_enc1(fl);
    let be = to_enc1(bl);
    let k = max(mix(g.text.y, g.text.z, fe), 0.0);
    let c = cov * (k + 1.0) / (cov * k + 1.0);
    let goal = to_enc1(mix(bl, fl, c));
    let d = fe - be;
    let a_lin = clamp((goal - be) / select(d, 1.0, abs(d) < 1e-6), 0.0, 1.0);
    let w = smoothstep(0.02, 0.06, abs(d));
    return mix(c, a_lin, w);
}

@fragment
fn fs(i: VOut) -> @location(0) vec4<f32> {
    if (i.px.x < i.clip.x || i.px.y < i.clip.y || i.px.x >= i.clip.z || i.px.y >= i.clip.w) {
        discard;
    }
    let kind = u32(i.p.z);
    var a = 1.0;
    if (kind == FILL || kind == BORDER || kind == SHADOW) {
        let half = i.rect.zw * 0.5;
        let c = i.rect.xy + half;
        let rad = min(i.p.x, min(half.x, half.y));
        let d = sd_round_rect(i.px - c, half, rad);
        if (kind == FILL) {
            if (rad <= 0.0) {
                a = 1.0;
            } else {
                a = clamp(0.5 - d, 0.0, 1.0);
            }
        } else if (kind == BORDER) {
            let w = i.p.y;
            a = clamp(0.5 - d, 0.0, 1.0) * clamp(0.5 + d + w, 0.0, 1.0);
        } else {
            // Close to a gaussian of sigma blur / 2 over the shape: half at the edge, and gone
            // before the quad ends. Its corners are rounder than the shape's.
            let blur = max(i.p.y, 0.5);
            let round = min(i.p.x + blur * 0.5, min(half.x, half.y));
            let far = sd_round_rect(i.px - c, half, round);
            a = clamp(1.012 / (1.0 + exp(3.4 * far / blur)) - 0.006, 0.0, 1.0);
        }
        return vec4<f32>(i.color.rgb * i.color.a * a, i.color.a * a);
    }
    if (kind == MASK) {
        var cov = textureLoad(tmask, vec2<i32>(floor(i.tc)), 0).r;
        if (g.text.x > 0.5) {
            // i.color and g.text_bg are in the output space; so is the unpacked background.
            var bg = g.text_bg.rgb;
            if (i.p.w > 0.5) {
                bg = out_rgb(unpack_bg(i.p.w));
            }
            cov = text_alpha(cov, i.color.rgb, bg);
        } else {
            // Legacy: light text on dark backgrounds gets slightly heavier coverage, dark text
            // lighter, so stems keep a similar weight in both themes in sRGB space.
            let l = luma(i.color.rgb);
            let e = mix(g.gamma.y, g.gamma.x, l);
            cov = pow(cov, e);
        }
        let al = i.color.a * cov;
        return vec4<f32>(i.color.rgb * al, al);
    }
    if (kind == COLOR) {
        let c = textureLoad(tcolor, vec2<i32>(floor(i.tc)), 0);
        return out_pm(c) * i.color.a;
    }
    if (kind == IMAGE) {
        // Bilinear, clamped half a texel inside the image's atlas rect (no bleeding).
        let dim = vec2<f32>(textureDimensions(timage));
        let lo = i.seg.xy + vec2<f32>(0.5, 0.5);
        let hi = max(i.seg.xy + i.seg.zw - vec2<f32>(0.5, 0.5), lo);
        let t = clamp(i.tc, lo, hi) / dim;
        let c = textureSampleLevel(timage, simage, t, 0.0);
        return out_pm(vec4<f32>(c.rgb * c.a, c.a)) * i.color.a;
    }
    if (kind == CURL) {
        let thick = max(i.p.y, 1.0);
        let amp = max(i.rect.w * 0.5 - thick * 0.5, 0.5);
        let mid = i.rect.y + i.rect.w * 0.5;
        // p.x is the wave length: a whole number of them per cell, so the wave runs on through
        // the next cell. Distance to the curve, not straight up, keeps the stroke even.
        let k = 6.2831853 / max(i.p.x, 2.0);
        let ph = (i.px.x - i.rect.x) * k;
        let y = mid + amp * sin(ph);
        let slope = amp * k * cos(ph);
        let d = abs(i.px.y - y) / sqrt(1.0 + slope * slope);
        a = clamp(thick * 0.5 + 0.5 - d, 0.0, 1.0);
        return vec4<f32>(i.color.rgb * i.color.a * a, i.color.a * a);
    }
    if (kind == LINE) {
        let d = sd_segment(i.px, i.seg.xy, i.seg.zw) - i.p.y * 0.5;
        a = clamp(0.5 - d, 0.0, 1.0);
        return vec4<f32>(i.color.rgb * i.color.a * a, i.color.a * a);
    }
    return vec4<f32>(i.color.rgb * i.color.a, i.color.a);
}

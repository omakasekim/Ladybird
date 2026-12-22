// One pipeline for everything: instanced quads whose `kind` picks the fragment path.
// Colours are sRGB values blended in sRGB space (non-sRGB target), premultiplied alpha.

struct Globals {
    size: vec2<f32>,
    // Text contrast: coverage exponent for light-on-dark (x) and dark-on-light (y).
    gamma: vec2<f32>,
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
    if (kind == SHADOW) {
        let e = v.p.y * 1.5;
        r = vec4<f32>(r.x - e, r.y - e, r.z + 2.0 * e, r.w + 2.0 * e);
    }
    let px = r.xy + corner * r.zw;
    o.px = px;
    o.tc = v.uv.xy + corner * v.uv.zw;
    o.pos = vec4<f32>(px.x / g.size.x * 2.0 - 1.0, 1.0 - px.y / g.size.y * 2.0, 0.0, 1.0);
    o.color = v.color;
    o.rect = v.rect;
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
            let blur = max(i.p.y, 0.5);
            a = 1.0 - smoothstep(-blur * 0.6, blur, d);
            a = a * a;
        }
        return vec4<f32>(i.color.rgb * i.color.a * a, i.color.a * a);
    }
    if (kind == MASK) {
        var cov = textureLoad(tmask, vec2<i32>(floor(i.tc)), 0).r;
        // Light text on dark backgrounds gets slightly heavier coverage, dark text lighter, so
        // stems keep a similar weight in both themes when blending in sRGB space.
        let l = luma(i.color.rgb);
        let e = mix(g.gamma.y, g.gamma.x, l);
        cov = pow(cov, e);
        let al = i.color.a * cov;
        return vec4<f32>(i.color.rgb * al, al);
    }
    if (kind == COLOR) {
        let c = textureLoad(tcolor, vec2<i32>(floor(i.tc)), 0);
        return c * i.color.a;
    }
    if (kind == IMAGE) {
        // Bilinear, clamped half a texel inside the image's atlas rect (no bleeding).
        let dim = vec2<f32>(textureDimensions(timage));
        let lo = i.seg.xy + vec2<f32>(0.5, 0.5);
        let hi = max(i.seg.xy + i.seg.zw - vec2<f32>(0.5, 0.5), lo);
        let t = clamp(i.tc, lo, hi) / dim;
        let c = textureSampleLevel(timage, simage, t, 0.0);
        return vec4<f32>(c.rgb * c.a, c.a) * i.color.a;
    }
    if (kind == CURL) {
        let thick = max(i.p.y, 1.0);
        let amp = max(i.rect.w * 0.5 - thick * 0.5, 0.5);
        let mid = i.rect.y + i.rect.w * 0.5;
        let period = max(i.rect.w * 2.2, 4.0);
        let y = mid + amp * sin((i.px.x - i.rect.x) * 6.2831853 / period);
        a = clamp(thick * 0.5 + 0.5 - abs(i.px.y - y), 0.0, 1.0);
        return vec4<f32>(i.color.rgb * i.color.a * a, i.color.a * a);
    }
    if (kind == LINE) {
        let d = sd_segment(i.px, i.seg.xy, i.seg.zw) - i.p.y * 0.5;
        a = clamp(0.5 - d, 0.0, 1.0);
        return vec4<f32>(i.color.rgb * i.color.a * a, i.color.a * a);
    }
    return vec4<f32>(i.color.rgb * i.color.a, i.color.a);
}

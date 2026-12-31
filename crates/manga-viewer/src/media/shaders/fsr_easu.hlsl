// AMD FidelityFX Super Resolution 1.0 - EASU (Edge Adaptive Spatial Upsampling)
// 12-tap クロスサンプリングによるエッジ方向推定と異方性 Lanczos2 近似フィルタ。
// 任意サイズ (dst_w, dst_h) へ直接出力する。

cbuffer Params : register(b0) {
    uint src_w;
    uint src_h;
    uint dst_w;
    uint dst_h;
    float4 _pad;
};

Texture2D<float4> SrcTex : register(t0);
RWTexture2D<float4> DstTex : register(u0);

float3 load_rgb(int2 p) {
    int2 maxp = int2((int)src_w - 1, (int)src_h - 1);
    p = clamp(p, int2(0, 0), maxp);
    return SrcTex.Load(int3(p, 0)).rgb;
}

float luma_fsr(float3 c) {
    return c.g + 0.5 * (c.r + c.b);
}

void easu_set(
    inout float2 dir,
    inout float len,
    float2 pp,
    bool biS, bool biT, bool biU, bool biV,
    float lA, float lB, float lC, float lD, float lE
) {
    float w = 0.0;
    if (biS) w = (1.0 - pp.x) * (1.0 - pp.y);
    if (biT) w = pp.x * (1.0 - pp.y);
    if (biU) w = (1.0 - pp.x) * pp.y;
    if (biV) w = pp.x * pp.y;

    float dc = lD - lC;
    float cb = lC - lB;
    float lenX = max(abs(dc), abs(cb));
    lenX = lenX > 0.0 ? rcp(lenX) : 0.0;
    float dirX = lD - lB;
    dir.x += dirX * w;
    lenX = saturate(abs(dirX) * lenX);
    lenX *= lenX;
    len += lenX * w;

    float ec = lE - lC;
    float ca = lC - lA;
    float lenY = max(abs(ec), abs(ca));
    lenY = lenY > 0.0 ? rcp(lenY) : 0.0;
    float dirY = lE - lA;
    dir.y += dirY * w;
    lenY = saturate(abs(dirY) * lenY);
    lenY *= lenY;
    len += lenY * w;
}

void easu_tap(
    inout float3 aC,
    inout float aW,
    float2 off,
    float2 dir,
    float2 len2,
    float lob,
    float clp,
    float3 c
) {
    float2 v;
    v.x = (off.x * dir.x) + (off.y * dir.y);
    v.y = (off.x * -dir.y) + (off.y * dir.x);
    v *= len2;
    float d2 = dot(v, v);
    d2 = min(d2, clp);

    // Lanczos2 近似（AMD FSR 1.0）
    float wB = 0.4 * d2 - 1.0;
    float wA = lob * d2 - 1.0;
    wB *= wB;
    wA *= wA;
    wB = (25.0 / 16.0) * wB - (25.0 / 16.0 - 1.0);
    float w = wB * wA;
    aC += c * w;
    aW += w;
}

[numthreads(16, 16, 1)]
void main(uint3 tid : SV_DispatchThreadID) {
    if (tid.x >= dst_w || tid.y >= dst_h) return;

    float2 scale = float2((float)src_w / (float)dst_w, (float)src_h / (float)dst_h);
    float2 pp = (float2(tid.xy) + 0.5) * scale - 0.5;
    float2 fp = floor(pp);
    pp -= fp;
    int2 ip = int2(fp);

    // 12-tap 配置:
    //     b c
    //   e f g h
    //   i j k l
    //     n o
    float3 b = load_rgb(ip + int2( 0, -1));
    float3 c = load_rgb(ip + int2( 1, -1));
    float3 e = load_rgb(ip + int2(-1,  0));
    float3 f = load_rgb(ip + int2( 0,  0));
    float3 g = load_rgb(ip + int2( 1,  0));
    float3 h = load_rgb(ip + int2( 2,  0));
    float3 i = load_rgb(ip + int2(-1,  1));
    float3 j = load_rgb(ip + int2( 0,  1));
    float3 k = load_rgb(ip + int2( 1,  1));
    float3 l = load_rgb(ip + int2( 2,  1));
    float3 n = load_rgb(ip + int2( 0,  2));
    float3 o = load_rgb(ip + int2( 1,  2));

    float bL = luma_fsr(b);
    float cL = luma_fsr(c);
    float eL = luma_fsr(e);
    float fL = luma_fsr(f);
    float gL = luma_fsr(g);
    float hL = luma_fsr(h);
    float iL = luma_fsr(i);
    float jL = luma_fsr(j);
    float kL = luma_fsr(k);
    float lL = luma_fsr(l);
    float nL = luma_fsr(n);
    float oL = luma_fsr(o);

    float2 dir = 0.0;
    float len = 0.0;
    easu_set(dir, len, pp, true,  false, false, false, bL, eL, fL, gL, jL);
    easu_set(dir, len, pp, false, true,  false, false, cL, fL, gL, hL, kL);
    easu_set(dir, len, pp, false, false, true,  false, fL, iL, jL, kL, nL);
    easu_set(dir, len, pp, false, false, false, true,  gL, jL, kL, lL, oL);

    float2 dir2 = dir * dir;
    float dirR = dir2.x + dir2.y;
    bool zro = dirR < (1.0 / 32768.0);
    dirR = zro ? 1.0 : rsqrt(dirR);
    dir = zro ? float2(1.0, 0.0) : dir * dirR;

    len = len * 0.5;
    len *= len;
    float stretch = (dir.x * dir.x + dir.y * dir.y) * rcp(max(abs(dir.x), abs(dir.y)));
    float2 len2 = float2(1.0 + (stretch - 1.0) * len, 1.0 - 0.5 * len);
    float lob = 0.5 + ((1.0 / 4.0 - 0.04) - 0.5) * len;
    float clp = rcp(lob);

    // リンギング防止クランプ（中心 4 画素の min/max）
    float3 min4 = min(min(f, g), min(j, k));
    float3 max4 = max(max(f, g), max(j, k));

    float3 aC = 0.0;
    float aW = 0.0;
    easu_tap(aC, aW, float2( 0.0, -1.0) - pp, dir, len2, lob, clp, b);
    easu_tap(aC, aW, float2( 1.0, -1.0) - pp, dir, len2, lob, clp, c);
    easu_tap(aC, aW, float2(-1.0,  0.0) - pp, dir, len2, lob, clp, e);
    easu_tap(aC, aW, float2( 0.0,  0.0) - pp, dir, len2, lob, clp, f);
    easu_tap(aC, aW, float2( 1.0,  0.0) - pp, dir, len2, lob, clp, g);
    easu_tap(aC, aW, float2( 2.0,  0.0) - pp, dir, len2, lob, clp, h);
    easu_tap(aC, aW, float2(-1.0,  1.0) - pp, dir, len2, lob, clp, i);
    easu_tap(aC, aW, float2( 0.0,  1.0) - pp, dir, len2, lob, clp, j);
    easu_tap(aC, aW, float2( 1.0,  1.0) - pp, dir, len2, lob, clp, k);
    easu_tap(aC, aW, float2( 2.0,  1.0) - pp, dir, len2, lob, clp, l);
    easu_tap(aC, aW, float2( 0.0,  2.0) - pp, dir, len2, lob, clp, n);
    easu_tap(aC, aW, float2( 1.0,  2.0) - pp, dir, len2, lob, clp, o);

    float3 pix = clamp(aC / max(aW, 1e-6), min4, max4);
    DstTex[tid.xy] = float4(saturate(pix), 1.0);
}

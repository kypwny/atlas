// Atlas CoD Game-Client HLSL Shader Suite (D3D9 SM3.0 + D3D11 SM4.0 / DXVK)
// SPDX-License-Identifier: GPL-3.0-only

#ifdef D3D11_TARGET
cbuffer Globals : register(b0)
{
    row_major float4x4 u_view_proj;      // c0..c3
    row_major float4x4 u_inv_view_proj;  // c4..c7
    float4 u_light_time;                 // c8: xyz = sun dir, w = game time (sec)
    float4 u_eye_mode;                   // c9: xyz = eye pos, w = shading mode
    float4 u_sun_fog;                    // c10: xyz = sun linear RGB, w = fog_dist (0 = studio)
    float4 u_sky_fog;                    // c11: xyz = sky zenith RGB, w = fog_start
    float4 u_fog_col;                    // c12: xyz = fog horizon RGB, w = fog_opacity
    float4 u_feat_counts;                // c13: x = normal_on, y = spec_on, z = light_count, w = lmap_strength
    float4 u_surf_params;                // c14: xyz = envMapParms, w = has_lmap (0/1)
    float4 u_surf_extra;                 // c15: x = alpha_test_mode, y = premul, z = has_layer2, w = is_water
    float4 u_dyn_pos_rad[8];             // c16..c23: xyz = pos, w = inv_radius
    float4 u_dyn_col_spot[8];            // c24..c31: xyz = linear color, w = cos_outer (-2 = omni)
    float4 u_dyn_dir_inner[8];           // c32..c39: xyz = spot axis, w = inv(cos_inner - cos_outer)
    float4 u_vision_film;                // c40: x = brightness, y = contrast, z = desat, w = glow_boost
    float4 u_vision_light;               // c41: xyz = light_tint, w = mode (0=norm,1=invert,2=thermal,3=nvg)
    float4 u_vision_dark;                // c42: xyz = dark_tint, w = enable (0/1)
};

Texture2D t_color   : register(t0);
Texture2D t_normal  : register(t1);
Texture2D t_spec    : register(t2);
Texture2D t_lmap    : register(t3);
Texture2D t_color2  : register(t4);
SamplerState s_main : register(s0);
SamplerState s_lmap : register(s1);

float4 sample_tex0(float2 uv) { return t_color.Sample(s_main, uv); }
float4 sample_tex1(float2 uv) { return t_normal.Sample(s_main, uv); }
float4 sample_tex2(float2 uv) { return t_spec.Sample(s_main, uv); }
float4 sample_lmap(float2 uv) { return t_lmap.Sample(s_lmap, uv); }
float4 sample_tex4(float2 uv) { return t_color2.Sample(s_main, uv); }
#else
row_major float4x4 u_view_proj     : register(c0);
row_major float4x4 u_inv_view_proj : register(c4);
float4 u_light_time                : register(c8);
float4 u_eye_mode                  : register(c9);
float4 u_sun_fog                   : register(c10);
float4 u_sky_fog                   : register(c11);
float4 u_fog_col                   : register(c12);
float4 u_feat_counts               : register(c13);
float4 u_surf_params               : register(c14);
float4 u_surf_extra                : register(c15);
float4 u_dyn_pos_rad[8]            : register(c16);
float4 u_dyn_col_spot[8]           : register(c24);
float4 u_dyn_dir_inner[8]          : register(c32);
float4 u_vision_film               : register(c40);
float4 u_vision_light              : register(c41);
float4 u_vision_dark               : register(c42);

sampler2D s_color  : register(s0);
sampler2D s_normal : register(s1);
sampler2D s_spec   : register(s2);
sampler2D s_lmap   : register(s3);
sampler2D s_color2 : register(s4);

float4 sample_tex0(float2 uv) { return tex2D(s_color, uv); }
float4 sample_tex1(float2 uv) { return tex2D(s_normal, uv); }
float4 sample_tex2(float2 uv) { return tex2D(s_spec, uv); }
float4 sample_lmap(float2 uv) { return tex2D(s_lmap, uv); }
float4 sample_tex4(float2 uv) { return tex2D(s_color2, uv); }
#endif

struct VsWorldIn
{
    float3 pos      : POSITION0;
    float3 normal   : NORMAL0;
    float4 tangent  : TANGENT0;
    float2 uv       : TEXCOORD0;
    float2 lmap_uv  : TEXCOORD1;
    float4 color    : COLOR0;
    float4 layer    : COLOR1;
};

struct PsWorldIn
{
    float4 clip_pos : SV_POSITION;
    float3 world_p  : TEXCOORD0;
    float3 normal   : TEXCOORD1;
    float4 tangent  : TEXCOORD2;
    float4 uvs      : TEXCOORD3;
    float4 color    : COLOR0;
    float4 layer    : COLOR1;
};

PsWorldIn vs_world(VsWorldIn v)
{
    PsWorldIn o;
    float3 pos = v.pos;
    // Live foliage wind sway when u_surf_extra.w >= 1.5 (foliage material flag).
    if (u_surf_extra.w > 1.5)
    {
        float t = u_light_time.w;
        float phase = t * 1.85 + pos.x * 0.032 + pos.y * 0.027;
        float sway = (sin(phase) + 0.45 * sin(phase * 2.3 + pos.z * 0.05)) * 1.65;
        pos.x += sway;
        pos.y += sway * 0.65;
    }
    o.clip_pos = mul(float4(pos, 1.0), u_view_proj);
    o.world_p = pos;
    o.normal = v.normal;
    o.tangent = v.tangent;
    o.uvs = float4(v.uv, v.lmap_uv);
    o.color = v.color;
    o.layer = v.layer;
    return o;
}

float3 apply_vision_grade(float3 rgb)
{
    if (u_vision_dark.w < 0.5)
    {
        return rgb;
    }
    float lum = dot(rgb, float3(0.299, 0.587, 0.114));
    int vmode = (int)(u_vision_light.w + 0.5);
    if (vmode == 2) // Thermal IR
    {
        float heat = saturate(pow(saturate(lum * 1.25), 0.78));
        float3 cold = float3(0.05, 0.08, 0.22);
        float3 mid  = float3(0.45, 0.55, 0.72);
        float3 hot  = float3(1.00, 0.98, 0.88);
        return (heat < 0.5) ? lerp(cold, mid, heat * 2.0) : lerp(mid, hot, (heat - 0.5) * 2.0);
    }
    float3 c = lerp(rgb, lum.xxx, saturate(u_vision_film.z));
    float3 tint = lerp(u_vision_dark.xyz, u_vision_light.xyz, saturate(lum));
    c *= tint;
    c = (c - 0.5) * u_vision_film.y + 0.5 + u_vision_film.x;
    // Soft bloom highlight lift from r_glowBloomIntensity0.
    float hi = max(lum - 0.62, 0.0);
    c += c * (hi * u_vision_film.w * 0.85);
    if (vmode == 1) // r_filmInvert
    {
        c = 1.0 - saturate(c);
    }
    else if (vmode == 3) // Night vision green phosphor
    {
        float nvg = saturate(dot(saturate(c), float3(0.30, 0.59, 0.11)) * 1.35);
        c = float3(nvg * 0.28, nvg, nvg * 0.34);
    }
    return saturate(c);
}

float3 unpack_cod_normal(float4 nm)
{
    // BC5 / DXN stores X, Y in R, G with A == 1.0; DXT5nm stores X in A and Y in G.
    float2 xy = (nm.a > 0.992 && (abs(nm.r - nm.g) > 0.003 || abs(nm.r - 0.5) > 0.003))
        ? (nm.rg * 2.0 - 1.0)
        : (float2(nm.a, nm.g) * 2.0 - 1.0);
    float z = sqrt(saturate(1.0 - dot(xy, xy)));
    return float3(xy, z);
}

float4 ps_world(PsWorldIn i) : SV_TARGET
{
    int mode = (int)(u_eye_mode.w + 0.5);
    float3 n_geom = normalize(length(i.normal) > 1e-5 ? i.normal : float3(0.0, 0.0, 1.0));
    float3 L_sun = normalize(length(u_light_time.xyz) > 1e-5 ? u_light_time.xyz : float3(0.35, -0.45, 0.82));

    // Debug / inspection modes matching Viewer::Shading
    if (mode == 1) // Normals
    {
        return float4(n_geom * 0.5 + 0.5, 1.0);
    }
    if (mode == 2) // UvChecker
    {
        float2 cell = floor(i.uvs.xy * 16.0);
        float chk = fmod(abs(cell.x + cell.y), 2.0);
        float c = lerp(0.24, 0.82, chk);
        float d = saturate(dot(n_geom, L_sun)) * 0.55 + 0.45;
        return float4((c * d).xxx, 1.0);
    }
    if (mode == 3) // UvColor
    {
        return float4(frac(i.uvs.x), frac(i.uvs.y), 0.25, 1.0);
    }
    if (mode == 4) // VertexColor
    {
        return float4(i.color.rgb, 1.0);
    }
    if (mode == 5) // Surfaces
    {
        float d = saturate(dot(n_geom, L_sun)) * 0.65 + 0.35;
        return float4(i.layer.yzw * d, 1.0);
    }
    if (mode == 0) // Lit (clay)
    {
        float ndl = saturate(dot(n_geom, L_sun));
        float3 clay = (0.28 + 0.68 * ndl).xxx;
        return float4(sqrt(saturate(clay)), 1.0);
    }

    // Mode 6+: Full CoD Game-Client Textured Shading & Diagnostic Buffer Views
    bool has_lmap   = u_surf_params.w > 0.5;
    bool has_layer2 = u_surf_extra.z > 0.5;
    bool is_water   = (u_surf_extra.w > 0.5) && (u_surf_extra.w < 1.5);

    float2 uv = i.uvs.xy;
    float4 tex0 = sample_tex0(uv);

#ifdef D3D11_TARGET
    int atest = (int)(u_surf_extra.x + 0.5);
    if (atest == 1 && tex0.a <= 0.004) discard;
    if (atest == 2 && tex0.a >= 0.5) discard;
    if (atest == 3 && tex0.a < 0.5) discard;
#endif

    // Multi-layer `*` terrain / concrete blending using preserved vertex blend weight
    if (has_layer2)
    {
        float4 tex_b = sample_tex4(uv);
        float w = saturate(i.layer.x);
        float lum_a = dot(tex0.rgb, float3(0.3, 0.59, 0.11));
        float lum_b = dot(tex_b.rgb, float3(0.3, 0.59, 0.11));
        float h_blend = saturate(w * 1.25 + (lum_b - lum_a) * 0.22 * w * (1.0 - w));
        tex0.rgb = lerp(tex0.rgb, tex_b.rgb, h_blend);
    }

    if (mode == 8) // Albedo buffer
    {
        return float4(saturate(tex0.rgb * i.color.rgb), 1.0);
    }
    if (mode == 7) // Baked Lightmap buffer
    {
        if (has_lmap)
        {
            float4 lm = sample_lmap(i.uvs.zw);
            return float4(saturate(lm.rgb * 1.4), 1.0);
        }
        return float4(0.18, 0.18, 0.22, 1.0);
    }
    if (mode == 9) // Specular & Gloss buffer
    {
        float4 sp = sample_tex2(uv);
        return float4(saturate(sp.rgb), 1.0);
    }

    float3 to_eye = u_eye_mode.xyz - i.world_p;
    float view_dist = length(to_eye);
    float3 V = (view_dist > 1e-4) ? (to_eye / view_dist) : float3(0.0, 0.0, 1.0);

    bool is_map = u_sun_fog.w > 0.5;
    float fog_f = 0.0;
    if (is_map)
    {
        float fog_d = max(view_dist - u_sky_fog.w, 0.0);
        fog_f = saturate((1.0 - exp(-fog_d / max(u_sun_fog.w, 100.0))) * u_fog_col.w);
    }

    // Retail pass modes (u_surf_extra.y):
    // 0 = lit, 1 = lit premul, 2 = multiply decal, 3 = emissive alpha, 4 = emissive additive/premul
    int pass_mode = (int)(u_surf_extra.y + 0.5);
    [branch]
    if (pass_mode >= 2)
    {
        float3 base_col = saturate(tex0.rgb * i.color.rgb);
        float out_a = tex0.a * i.color.a;
        if (pass_mode == 2) // Multiply decal: unlit, fog toward white (1.0) so distant decals vanish cleanly
        {
            return float4(lerp(base_col, float3(1.0, 1.0, 1.0), fog_f), out_a);
        }
        // Emissive / Unlit: never darkened by lightmap or sun shadow
        float3 em_lin = base_col * base_col;
        float3 fog_target = (pass_mode == 4) ? float3(0.0, 0.0, 0.0) : u_fog_col.xyz;
        em_lin = lerp(em_lin, fog_target, fog_f);
        float3 out_em = apply_vision_grade(sqrt(saturate(em_lin)));
        if (pass_mode == 4)
        {
            out_em *= out_a;
        }
        return float4(out_em, out_a);
    }

    // Tangent basis + normal mapping (with live dual-wave water ripples on water surfaces!)
    float3 N = n_geom;
    if (is_water)
    {
        float t = u_light_time.w;
        float2 wuv1 = uv * 0.42 + float2(t * 0.032, t * 0.021);
        float2 wuv2 = uv * 0.73 - float2(t * 0.024, -t * 0.029);
        float3 wn1 = unpack_cod_normal(sample_tex1(wuv1));
        float3 wn2 = unpack_cod_normal(sample_tex1(wuv2));
        float3 wn = normalize(float3((wn1.xy + wn2.xy) * 0.65, wn1.z * wn2.z));
        float3 T = i.tangent.xyz - n_geom * dot(n_geom, i.tangent.xyz);
        float tlen = length(T);
        if (tlen > 1e-4)
        {
            T /= tlen;
            float3 B = cross(n_geom, T) * i.tangent.w;
            N = normalize(T * wn.x + B * wn.y + n_geom * wn.z);
        }
    }
    else if (u_feat_counts.x > 0.5)
    {
        float3 tn = unpack_cod_normal(sample_tex1(uv));
        float3 T = i.tangent.xyz - n_geom * dot(n_geom, i.tangent.xyz);
        float tlen = length(T);
        if (tlen > 1e-4)
        {
            T /= tlen;
            float3 B = cross(n_geom, T) * i.tangent.w;
            N = normalize(T * tn.x + B * tn.y + n_geom * tn.z);
        }
    }

    // Gamma-2.0 -> linear albedo (matching CoD D3D9 shader pipeline)
    float3 base_srgb = is_water ? float3(0.16, 0.29, 0.36) : (tex0.rgb * i.color.rgb);
    float3 albedo = base_srgb * base_srgb;

    // Specular & glossiness
    float3 spec_col = float3(0.04, 0.04, 0.04);
    float gloss = is_water ? 0.86 : 0.18;
    if (is_water)
    {
        spec_col = float3(0.22, 0.25, 0.28);
    }
    else if (u_feat_counts.y > 0.5)
    {
        float4 sp = sample_tex2(uv);
        spec_col = max(sp.rgb * sp.rgb, float3(0.02, 0.02, 0.02));
        gloss = saturate(sp.a);
    }
    float spec_pow = exp2(9.37752 * gloss);
    float spec_norm = min((spec_pow + 2.0) * 0.04, 12.0);

    // Baked lightmap occlusion & irradiance when available
    float3 sun_rgb = is_map ? u_sun_fog.xyz : float3(0.95, 0.94, 0.92);
    float3 sky_rgb = is_map ? u_sky_fog.xyz : float3(0.18, 0.24, 0.34);
    float3 gnd_rgb = is_map ? (u_fog_col.xyz * 0.45) : float3(0.10, 0.10, 0.12);

    float hemi = N.z * 0.5 + 0.5;
    float3 hemi_amb = lerp(gnd_rgb, sky_rgb * 0.65 + float3(0.08, 0.08, 0.09), hemi);
    float3 ambient = hemi_amb;
    float sun_shadow = 1.0;
    if (has_lmap)
    {
        float4 lm = sample_lmap(i.uvs.zw);
        float3 lm_lin = lm.rgb * lm.rgb * 2.2;
        float lm_str = saturate(u_feat_counts.w);
        ambient = lerp(hemi_amb, lm_lin + float3(0.035, 0.035, 0.04), lm_str);
        sun_shadow = lerp(1.0, lm.a, lm_str);
    }

    // Sun direct diffuse & Blinn-Phong specular
    float ndl_sun = saturate(dot(N, L_sun));
    float3 H_sun = normalize(L_sun + V);
    float ndh_sun = saturate(dot(N, H_sun));
    float3 direct_diff = sun_rgb * (ndl_sun * 1.25 * sun_shadow);
    float3 direct_spec = sun_rgb * (pow(max(ndh_sun, 1e-4), spec_pow) * spec_norm * ndl_sun * sun_shadow) * spec_col;

    // Dynamic & Primary Omni / Spot / Hero Lights (up to 8 nearest per draw, w = inv_radius > 0 when active)
    [unroll]
    for (int li = 0; li < 8; ++li)
    {
        float inv_rad = u_dyn_pos_rad[li].w;
        if (inv_rad > 0.0)
        {
            float3 to_light = u_dyn_pos_rad[li].xyz - i.world_p;
            float dist = length(to_light);
            float d_norm = dist * inv_rad;
            if (d_norm < 1.0 && dist > 1e-3)
            {
                float3 L = to_light / dist;
                float atten = (1.0 - d_norm * d_norm);
                atten *= atten;
                float cos_outer = u_dyn_col_spot[li].w;
                if (cos_outer > -1.5)
                {
                    float cos_cur = dot(-L, u_dyn_dir_inner[li].xyz);
                    float cone = saturate((cos_cur - cos_outer) * u_dyn_dir_inner[li].w);
                    atten *= cone * cone;
                }
                float ndl = saturate(dot(N, L));
                if (ndl > 0.0 && atten > 0.0)
                {
                    float3 lcol = u_dyn_col_spot[li].xyz * atten;
                    direct_diff += lcol * ndl;
                    float3 H = normalize(L + V);
                    float ndh = saturate(dot(N, H));
                    direct_spec += lcol * (pow(max(ndh, 1e-4), spec_pow) * spec_norm * ndl) * spec_col;
                }
            }
        }
    }

    // Environment reflection probe / sky reflection with CoD envMapParms Fresnel gated by specular reflectance
    float3 R = reflect(-V, N);
    float ndv = saturate(dot(N, V));
    bool default_env = !is_water && (u_surf_params.x >= 0.99) && (u_surf_params.y >= 0.99);
    float f_min = default_env ? 0.04 : u_surf_params.x;
    float f_max = default_env ? 0.25 : ((u_surf_params.y > 0.001) ? u_surf_params.y : (is_water ? 0.85 : (0.04 + 0.32 * gloss)));
    float f_exp = default_env ? 4.0  : ((u_surf_params.z > 0.01)  ? u_surf_params.z : 4.0);
    float fresnel = lerp(f_min, f_max, pow(1.0 - ndv, f_exp));
    float3 env_sky = lerp(u_fog_col.xyz, sky_rgb * 1.2 + sun_rgb * pow(saturate(dot(R, L_sun)), 24.0) * 0.5, saturate(R.z * 0.5 + 0.5));
    float3 env_tint = is_water ? float3(0.22, 0.25, 0.28) : spec_col;
    float3 env_refl = env_sky * fresnel * env_tint * (is_water ? 1.0 : saturate(gloss * 1.25 + 0.15));

    float3 lit = albedo * (ambient + direct_diff) + direct_spec + env_refl;

    // Exponential atmospheric distance fog in map mode
    if (is_map)
    {
        lit = lerp(lit, u_fog_col.xyz, fog_f);
    }

    // CoD filmic highlight shoulder + gamma-2.0 display encode + .vision color grading
    lit = lit / (1.0 + 0.22 * lit);
    float3 out_rgb = apply_vision_grade(sqrt(saturate(lit)));
    float out_a = is_water ? 0.88 : (tex0.a * i.color.a);
    if (pass_mode == 1)
    {
        out_rgb *= out_a;
    }
    return float4(out_rgb, out_a);
}

// ---- Fullscreen Sky Dome Pass -------------------------------------------------------------------

struct VsSkyIn
{
    float2 clip_xy : POSITION0;
};

struct PsSkyIn
{
    float4 clip_pos : SV_POSITION;
    float2 ndc      : TEXCOORD0;
};

PsSkyIn vs_sky(VsSkyIn v)
{
    PsSkyIn o;
    o.clip_pos = float4(v.clip_xy, 0.9999, 1.0);
    o.ndc = v.clip_xy;
    return o;
}

float4 ps_sky(PsSkyIn i) : SV_TARGET
{
    float4 far_p = mul(float4(i.ndc, 1.0, 1.0), u_inv_view_proj);
    float3 world_far = far_p.xyz / max(abs(far_p.w), 1e-6);
    float3 ray = normalize(world_far - u_eye_mode.xyz);
    float t_up = saturate(ray.z);
    float3 horizon = u_fog_col.xyz;
    float3 zenith = u_sky_fog.xyz;
    float3 sky = lerp(horizon, zenith, pow(t_up, 0.55));
    if (ray.z < 0.0)
    {
        sky = lerp(horizon, horizon * 0.42, saturate(-ray.z * 2.5));
    }
    if (u_sun_fog.w > 0.5)
    {
        float3 L_sun = normalize(u_light_time.xyz);
        float sd = saturate(dot(ray, L_sun));
        sky += u_sun_fog.xyz * (pow(sd, 16.0) * 0.18 + pow(sd, 380.0) * 1.65);
    }
    sky = sky / (1.0 + 0.22 * sky);
    return float4(apply_vision_grade(sqrt(saturate(sky))), 1.0);
}

// ---- Live Particle FX Pass ----------------------------------------------------------------------

struct PsFxIn
{
    float4 clip_pos : SV_POSITION;
    float3 world_p  : TEXCOORD0;
    float2 uv       : TEXCOORD1;
    float4 color    : COLOR0;
};

PsFxIn vs_fx(VsWorldIn v)
{
    PsFxIn o;
    o.clip_pos = mul(float4(v.pos, 1.0), u_view_proj);
    o.world_p = v.pos;
    o.uv = v.uv;
    o.color = v.color;
    return o;
}

float4 ps_fx(PsFxIn i) : SV_TARGET
{
    float4 t = sample_tex0(i.uv);
#ifdef D3D11_TARGET
    int atest = (int)(u_surf_extra.x + 0.5);
    if (atest == 1 && t.a <= 0.004) discard;
    if (atest == 2 && t.a >= 0.5) discard;
    if (atest == 3 && t.a < 0.5) discard;
#endif
    float4 c = t * i.color;
    if (u_surf_extra.y > 0.5)
    {
        c.rgb *= c.a;
    }
    if (u_sun_fog.w > 0.5)
    {
        float dist = length(u_eye_mode.xyz - i.world_p);
        float fog_d = max(dist - u_sky_fog.w, 0.0);
        float fog_f = saturate((1.0 - exp(-fog_d / max(u_sun_fog.w, 100.0))) * u_fog_col.w * 0.65);
        c.a *= (1.0 - fog_f * 0.5);
    }
    return c;
}

// ---- Unlit Line / Grid / Light Marker Gizmo Pass ------------------------------------------------

struct VsLineIn
{
    float3 pos   : POSITION0;
    float4 color : COLOR0;
};

struct PsLineIn
{
    float4 clip_pos : SV_POSITION;
    float4 color    : COLOR0;
};

PsLineIn vs_line(VsLineIn v)
{
    PsLineIn o;
    o.clip_pos = mul(float4(v.pos, 1.0), u_view_proj);
    o.color = v.color;
    return o;
}

float4 ps_line(PsLineIn i) : SV_TARGET
{
    return i.color;
}

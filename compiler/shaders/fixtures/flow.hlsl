Texture2D<float4> data;
RWTexture2D<float4> result;

[numthreads(8, 1, 1)]
void probe(uint3 id : SV_DispatchThreadID)
{
    float4 v = data[id.xy];
    float d = dot(v.xyz, float3(0.5, 0.25, 0.125));
    if (v.x < 0.0) {
        v.xy = v.yx;
        v.z = d + 2.0;
        result[id.xy + uint2(0, 1)] = v;
    } else {
        v.z = d - 2.0;
        if (v.w > 0.0) {
            v.y = -v.y;
            result[id.xy + uint2(0, 1)] = v;
        }
    }
    result[id.xy] = float4(v.xyz, saturate(d));
}

Texture2D<float> depth;
SamplerComparisonState cmp;
RWTexture2D<float> result;

[numthreads(8, 1, 1)]
void probe(uint3 id : SV_DispatchThreadID)
{
    static const float limits[8] = { 0, 0.25, 0.5, 0.75, 1, 0.5, 0.5, 0.5 };
    float2 uv = (float2(id.xy) + 0.5) / float2(8, 1);
    result[id.xy] = depth.SampleCmpLevelZero(cmp, uv, limits[id.x]);
}

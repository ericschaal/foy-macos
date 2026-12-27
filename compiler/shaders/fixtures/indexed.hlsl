Texture2D<float4> pixels;
SamplerState pointSampler;
RWTexture2D<uint> values;
RWStructuredBuffer<uint4> outputs;
cbuffer Table { uint4 numbers[5]; };

[numthreads(8, 1, 1)]
void probe(uint3 id : SV_DispatchThreadID)
{
    uint d = values[id.xy];
    uint n = numbers[id.x].x;
    values[id.xy] = n / d;
    float2 uv = (float2(id.x, 0) + 1.0) / float2(8, 2);
    float4 result = pixels.GatherGreen(pointSampler, uv);
    float adjust = pixels.SampleLevel(pointSampler, float2(0.5625, 0.25), 0.0, int2(-1, 1)).z;
    outputs[id.x] = uint4(n % d, (uint)adjust, (uint)dot(result, float4(1, 2, 4, 8)), n);
}

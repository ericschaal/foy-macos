cbuffer Dimensions { uint divisor; };
StructuredBuffer<int3> numerators;
RWStructuredBuffer<float3> quotients;

[numthreads(8, 1, 1)]
void probe(uint3 id : SV_DispatchThreadID)
{
    quotients[id.x] = float3(numerators[id.x]) / float(divisor);
}

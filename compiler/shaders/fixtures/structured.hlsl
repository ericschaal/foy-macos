StructuredBuffer<uint4> records;
RWStructuredBuffer<uint4> result;
[numthreads(8,1,1)]
void probe(uint3 id : SV_DispatchThreadID) {
    uint4 value = records[id.x - 1];
    result[id.x] = value.wzyx;
}

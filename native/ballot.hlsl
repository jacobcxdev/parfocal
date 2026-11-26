cbuffer Inputs : register(b0) {
    uint2 active;
    uint2 predicate;
    uint drop_upper;
}
RWStructuredBuffer<uint> result : register(u0);

groupshared uint next_half;
groupshared uint ballots[2][2];  // [false/true branch][low/high half]

[RootSignature("RootConstants(num32BitConstants=5, b0), UAV(u0)")]
[WaveSize(32)]
[numthreads(64, 1, 1)]
void main(uint group_lane : SV_GroupIndex) {
    if (group_lane == 0) {
        next_half = 0;
        result[130] = WaveGetLaneCount();
    }
    if (group_lane < 4)
        ballots[group_lane / 2][group_lane % 2] = 0;
    GroupMemoryBarrierWithGroupSync();

    // Assign one logical half per physical wave. SV_GroupIndex does not
    // specify a mapping to hardware wave lanes.
    uint ticket = 0;
    if (WaveIsFirstLane())
        InterlockedAdd(next_half, 1, ticket);
    uint half_index = WaveReadLaneFirst(ticket);
    uint lane = WaveGetLaneIndex();
    uint bit = 1u << lane;
    bool enabled = (active[half_index] & bit) != 0;
    bool taken = (predicate[half_index] & bit) != 0;
    if (enabled) {
        [branch]
        if (taken) {
            uint bits = WaveActiveBallot(true).x;
            if (WaveIsFirstLane())
                ballots[1][half_index] = bits;
        } else {
            uint bits = WaveActiveBallot(true).x;
            if (WaveIsFirstLane())
                ballots[0][half_index] = bits;
        }
    }
    GroupMemoryBarrierWithGroupSync();
    if (enabled) {
        uint index = 1 + 2 * (32 * half_index + lane);
        result[index] = ballots[taken][0];
        result[index + 1] = (drop_upper && taken) ? 0 : ballots[taken][1];
    }
}

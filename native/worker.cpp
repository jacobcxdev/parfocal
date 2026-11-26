#include <windows.h>
#include <bcrypt.h>
#include <d3d12.h>
#include <dxgi1_6.h>
#include <wrl/client.h>

#include <array>
#include <charconv>
#include <cstdint>
#include <cstring>
#include <iomanip>
#include <iostream>
#include <sstream>
#include <stdexcept>
#include <string>
#include <string_view>

#include "ballot.dxil.h"
#include "compiler_version.h"

using Microsoft::WRL::ComPtr;
using Words = std::array<std::uint32_t, 131>;
using Constants = std::array<std::uint32_t, 5>;

static void check(HRESULT hr, const char* operation) {
    if (FAILED(hr)) {
        std::ostringstream error;
        error << operation << " failed (0x" << std::hex << static_cast<DWORD>(hr) << ")";
        throw std::runtime_error(error.str());
    }
}

static std::uint32_t decimal(std::string_view input) {
    std::uint32_t value;
    auto end = input.data() + input.size();
    auto parsed = std::from_chars(input.data(), end, value);
    if (parsed.ec != std::errc{} || parsed.ptr != end)
        throw std::invalid_argument("mask words must be unsigned decimal 32-bit integers");
    return value;
}

static std::string utf8(const wchar_t* input) {
    int size = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, input, -1, nullptr, 0, nullptr, nullptr);
    if (!size)
        throw std::runtime_error("invalid adapter description");
    std::string output(size, '\0');
    if (!WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, input, -1, output.data(), size, nullptr, nullptr))
        throw std::runtime_error("adapter description conversion failed");
    output.pop_back();
    return output;
}

static std::string json_string(std::string_view input) {
    std::ostringstream out;
    out << '"';
    for (unsigned char c : input) {
        if (c == '"' || c == '\\') out << '\\' << c;
        else if (c < 32) out << "\\u" << std::hex << std::setfill('0') << std::setw(4) << unsigned(c);
        else out << c;
    }
    out << '"';
    return out.str();
}

static std::string shader_sha256() {
    std::array<UCHAR, 32> hash{};
    // CNG's input buffer is read-only despite the non-const signature.
    auto status = BCryptHash(BCRYPT_SHA256_ALG_HANDLE, nullptr, 0,
        const_cast<PUCHAR>(ballot_dxil), sizeof(ballot_dxil), hash.data(), static_cast<ULONG>(hash.size()));
    if (status < 0)
        throw std::runtime_error("could not hash the embedded DXIL");
    std::ostringstream out;
    for (auto byte : hash)
        out << std::hex << std::setfill('0') << std::setw(2) << unsigned(byte);
    return out.str();
}

static ComPtr<ID3D12Resource> buffer(ID3D12Device* device, D3D12_HEAP_TYPE type,
                                     D3D12_RESOURCE_STATES state) {
    D3D12_HEAP_PROPERTIES heap{};
    heap.Type = type;
    heap.CreationNodeMask = heap.VisibleNodeMask = 1;
    D3D12_RESOURCE_DESC desc{};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    desc.Width = sizeof(Words);
    desc.Height = desc.DepthOrArraySize = desc.MipLevels = desc.SampleDesc.Count = 1;
    desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    if (type == D3D12_HEAP_TYPE_DEFAULT)
        desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    ComPtr<ID3D12Resource> resource;
    check(device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, nullptr,
        IID_PPV_ARGS(&resource)), "CreateCommittedResource");
    return resource;
}

static void transition(ID3D12GraphicsCommandList* list, ID3D12Resource* resource,
                       D3D12_RESOURCE_STATES before, D3D12_RESOURCE_STATES after) {
    D3D12_RESOURCE_BARRIER barrier{};
    barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    barrier.Transition = {resource, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, before, after};
    list->ResourceBarrier(1, &barrier);
}

static Words dispatch(ID3D12Device* device, const Constants& inputs) {
    ComPtr<ID3D12RootSignature> root;
    check(device->CreateRootSignature(0, ballot_dxil, sizeof(ballot_dxil), IID_PPV_ARGS(&root)),
        "CreateRootSignature");
    D3D12_COMPUTE_PIPELINE_STATE_DESC pipeline_desc{};
    pipeline_desc.pRootSignature = root.Get();
    pipeline_desc.CS = {ballot_dxil, sizeof(ballot_dxil)};
    ComPtr<ID3D12PipelineState> pipeline;
    check(device->CreateComputePipelineState(&pipeline_desc, IID_PPV_ARGS(&pipeline)),
        "CreateComputePipelineState (requires cs_6_6 with wave size 32)");

    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> list;
    constexpr auto type = D3D12_COMMAND_LIST_TYPE_DIRECT;
    check(device->CreateCommandAllocator(type, IID_PPV_ARGS(&allocator)), "CreateCommandAllocator");
    check(device->CreateCommandList(0, type, allocator.Get(), pipeline.Get(), IID_PPV_ARGS(&list)),
        "CreateCommandList");
    D3D12_COMMAND_QUEUE_DESC queue_desc{};
    queue_desc.Type = type;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12Fence> fence;
    check(device->CreateCommandQueue(&queue_desc, IID_PPV_ARGS(&queue)), "CreateCommandQueue");
    check(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "CreateFence");

    auto upload = buffer(device, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
    auto gpu = buffer(device, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COPY_DEST);
    auto readback = buffer(device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST);
    Words words;
    words.fill(0xcccccccc);
    words[0] = words[129] = 0x51a7c0de;
    D3D12_RANGE empty{};
    void* mapped;
    check(upload->Map(0, &empty, &mapped), "Map upload");
    std::memcpy(mapped, words.data(), sizeof(words));
    upload->Unmap(0, nullptr);

    list->CopyResource(gpu.Get(), upload.Get());
    transition(list.Get(), gpu.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    list->SetComputeRootSignature(root.Get());
    list->SetComputeRoot32BitConstants(0, static_cast<UINT>(inputs.size()), inputs.data(), 0);
    list->SetComputeRootUnorderedAccessView(1, gpu->GetGPUVirtualAddress());
    list->Dispatch(1, 1, 1);
    transition(list.Get(), gpu.Get(), D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
    list->CopyResource(readback.Get(), gpu.Get());
    check(list->Close(), "Close");
    ID3D12CommandList* lists[] = {list.Get()};
    queue->ExecuteCommandLists(1, lists);
    check(queue->Signal(fence.Get(), 1), "Signal");
    check(fence->SetEventOnCompletion(1, nullptr), "Wait for readback fence");
    check(device->GetDeviceRemovedReason(), "D3D12 device");
    if (fence->GetCompletedValue() != 1)
        throw std::runtime_error("readback fence did not complete");
    D3D12_RANGE range{0, sizeof(words)};
    check(readback->Map(0, &range, &mapped), "Map readback");
    std::memcpy(words.data(), mapped, sizeof(words));
    readback->Unmap(0, &empty);
    return words;
}

static void run(const Constants& inputs) {
    ComPtr<IDXGIFactory6> factory;
    check(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)), "CreateDXGIFactory2");
    ComPtr<IDXGIAdapter1> adapter;
    check(factory->EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
        IID_PPV_ARGS(&adapter)), "Select high-performance adapter");
    DXGI_ADAPTER_DESC1 adapter_desc{};
    check(adapter->GetDesc1(&adapter_desc), "GetDesc1");
    if (adapter_desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE)
        throw std::runtime_error("hardware adapter required");
    ComPtr<ID3D12Device> device;
    check(D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&device)), "D3D12CreateDevice");
    LARGE_INTEGER driver{};
    check(adapter->CheckInterfaceSupport(__uuidof(IDXGIDevice), &driver), "Query driver version");
    auto hash = shader_sha256();
    auto words = dispatch(device.Get(), inputs);
    if (words[130] != 32)
        throw std::runtime_error("shader did not report physical wave width 32");
    std::cout << "{\"backend\":\"d3d12\",\"device\":" << json_string(utf8(adapter_desc.Description))
        << ",\"driver\":\"" << HIWORD(driver.HighPart) << "." << LOWORD(driver.HighPart) << "."
        << HIWORD(driver.LowPart) << "." << LOWORD(driver.LowPart) << "\",\"compiler\":"
        << json_string(dxc_version) << ",\"shader_sha256\":\"" << hash
        << "\",\"wave_width\":" << words[130] << ",\"words\":[";
    for (size_t i = 0; i < 130; ++i)
        std::cout << (i ? "," : "") << words[i];
    std::cout << "]}\n";
}

int main(int argc, char** argv) {
    try {
        if (argc != 6 || (std::string_view(argv[1]) != "faulty" && std::string_view(argv[1]) != "corrected"))
            throw std::invalid_argument("usage: parfocal-d3d12 <corrected|faulty> <active-low> <active-high> <predicate-low> <predicate-high>");
        run({decimal(argv[2]), decimal(argv[3]), decimal(argv[4]), decimal(argv[5]), std::string_view(argv[1]) == "faulty"});
        return 0;
    } catch (const std::exception& error) {
        std::cerr << error.what() << '\n';
        return 1;
    }
}

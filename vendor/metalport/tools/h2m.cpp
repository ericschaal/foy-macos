// Translate a DXBC program via Unity's HLSLcc. Each optional argument describes
// a relocated scalar in the constant buffer layout planned by MetalPort.
#include "hlslcc.h"
#include <algorithm>
#include <array>
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <iostream>
#include <map>
#include <sstream>
#include <string>
#include <vector>

struct Reflection final : HLSLccReflection {
    using Targets = std::array<int32_t, 4>;
    std::map<unsigned, std::map<unsigned, Targets>> layout;
    std::map<std::pair<MetalResource, unsigned>, unsigned> bindings;
    bool failed = false;
    bool pointSize = false;

    bool add(const char *arg) {
        unsigned binding, reg, lane, target;
        char a, b, c;
        std::istringstream in(arg);
        if (!(in >> binding >> a >> reg >> b >> lane >> c >> target)
            || !in.eof() || a != ':' || b != ':' || c != ':'
            || binding >= 14 || reg >= 4096 || lane >= 4 || target >= 4096 || reg == target)
            return false;
        auto& table = layout[binding];
        auto& targets = table.emplace(reg, Targets{{-1, -1, -1, -1}}).first->second;
        if (targets[lane] != -1) return false;
        targets[lane] = int32_t(target);
        return true;
    }

    bool GetMetalRegisterLayout(uint32_t binding, uint32_t reg, bool dynamic,
                                int32_t (&targets)[4]) override {
        auto slot = layout.find(binding);
        if (slot == layout.end()) return false;
        if (dynamic) {
            OnDiagnostics("Dynamic indexing conflicts with a relocated scalar", 0, true);
            return false;
        }
        auto item = slot->second.find(reg);
        if (item == slot->second.end()) return false;
        std::copy(item->second.begin(), item->second.end(), targets);
        return true;
    }

    void OnDiagnostics(const std::string& msg, int, bool error) override {
        failed |= error;
        std::fprintf(stderr, "%s: %s\n", error ? "error" : "warning", msg.c_str());
    }

    void OnMetalBinding(MetalResource kind, uint32_t reg, uint32_t slot) override {
        const auto result = bindings.emplace(std::make_pair(kind, reg), slot);
        if (result.first->second != slot)
            OnDiagnostics("Ambiguous resource binding", 0, true);
    }

    void OnVertexProgramOutput(const std::string&, const std::string& semantic, int index) override {
        if (semantic == "PSIZE" && index == 0) pointSize = true;
    }

    void writeBindings() const {
        std::printf("{\"point_size\":%s,\"bindings\":[", pointSize ? "true" : "false");
        bool first = true;
        for (const auto& pair : bindings) {
            std::printf("%s[%u,%u,%u]", first ? "" : ",", unsigned(pair.first.first),
                        pair.first.second, pair.second);
            first = false;
        }
        std::puts("]}");
    }
};

int main(int argc, char **argv) {
    if (argc < 3) {
        std::fprintf(stderr, "usage: h2m file.dxbc|- flagsHex [--bindings] [cb:reg:lane:target ...]\n");
        return 2;
    }
    Reflection reflection;
    const bool outputBindings = argc > 3 && std::string(argv[3]) == "--bindings";
    for (int i = outputBindings ? 4 : 3; i < argc; ++i) {
        if (!reflection.add(argv[i])) {
            std::fprintf(stderr, "Invalid register layout: %s\n", argv[i]);
            return 2;
        }
    }
    std::ifstream file;
    bool fromStdin = std::string(argv[1]) == "-";
    if (!fromStdin) file.open(argv[1], std::ios::binary);
    std::istream& input = fromStdin ? std::cin : file;
    std::vector<char> code((std::istreambuf_iterator<char>(input)), std::istreambuf_iterator<char>());
    if (code.size() < 32 || std::string(code.data(), 4) != "DXBC") {
        std::fprintf(stderr, "Expected Direct3D shader bytecode\n");
        return 2;
    }
    unsigned flags = unsigned(std::strtoul(argv[2], nullptr, 16)) | HLSLCC_FLAG_METAL_DEFAULT_POINT_SIZE;
    GLSLCrossDependencyData dep;
    HLSLccSamplerPrecisionInfo precision;
    GLSLShader output;
    GlExtensions ext = {};
    if (!TranslateHLSLFromMem(code.data(), flags, LANG_METAL, &ext, &dep, precision, reflection, &output)
        || reflection.failed || output.sourceCode.empty()) return 1;
    if (outputBindings) reflection.writeBindings();
    return std::fputs(output.sourceCode.c_str(), stdout) == EOF ? 1 : 0;
}

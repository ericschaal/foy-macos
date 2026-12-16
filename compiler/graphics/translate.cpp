// One isolated HLSLcc invocation. stdout is a single JSON record, a newline,
// then the exact MSL source. The Rust caller validates both before caching.
#include "hlslcc.h"

#include <algorithm>
#include <array>
#include <charconv>
#include <cstdint>
#include <cstring>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <map>
#include <set>
#include <sstream>
#include <stdexcept>
#include <string>
#include <string_view>
#include <vector>

namespace {
using std::string;
using std::string_view;

unsigned number(string_view text, int base = 10) {
    unsigned result = 0;
    const auto end = text.data() + text.size();
    const auto parsed = std::from_chars(text.data(), end, result, base);
    if (parsed.ec != std::errc{} || parsed.ptr != end)
        throw std::invalid_argument("invalid numeric argument");
    return result;
}

struct Diagnostics : HLSLccReflection {
    bool failed = false;

    void OnDiagnostics(const string &message, int line, bool error) override {
        failed |= error;
        std::cerr << (error ? "error" : "warning") << " at " << line << ": " << message << '\n';
    }
};

class Graphics final : public Diagnostics {
    using Slot = std::pair<uint32_t, uint32_t>;
    using Lanes = std::array<int32_t, 4>;
    std::map<Slot, Lanes> moves;
    std::set<unsigned> adjusted;
    std::map<Slot, uint32_t> bindings;
    bool pointSize = false;

public:
    void relocate(string_view spec) {
        const auto field = [&spec]() {
            auto colon = spec.find(':');
            if (colon == string_view::npos)
                throw std::invalid_argument("expected buffer:register:lane:target");
            unsigned value = number(spec.substr(0, colon));
            spec.remove_prefix(colon + 1);
            return value;
        };
        const auto buffer = field();
        const auto reg = field();
        const auto lane = field();
        const auto target = number(spec);
        if (buffer >= 14 || reg >= 4096 || lane >= 4 || target >= 4096 || target == reg)
            throw std::invalid_argument("constant relocation out of range");
        auto &to = moves.try_emplace(Slot(buffer, reg), Lanes{-1, -1, -1, -1}).first->second[lane];
        if (to != -1) throw std::invalid_argument("duplicate constant relocation");
        to = static_cast<int32_t>(target);
        adjusted.insert(buffer);
    }

    bool GetMetalRegisterLayout(uint32_t buffer, uint32_t reg, bool dynamic,
                                int32_t (&result)[4]) override {
        if (dynamic && adjusted.count(buffer))
            throw std::runtime_error("dynamic indexing of relocated constants");
        auto found = moves.find({buffer, reg});
        if (found == moves.end()) return false;
        std::copy_n(found->second.data(), 4, result);
        return true;
    }

    void OnMetalBinding(MetalResource space, uint32_t reg, uint32_t slot) override {
        const Slot key(static_cast<uint32_t>(space), reg);
        if (bindings.try_emplace(key, slot).first->second != slot)
            throw std::runtime_error("conflicting Metal resource assignments");
    }

    void OnVertexProgramOutput(const string &, const string &semantic, int index) override {
        pointSize |= semantic == "PSIZE" && index == 0;
    }

    void write(std::ostream &out) const {
        out << "{\"bindings\":[";
        for (auto it = bindings.begin(); it != bindings.end(); ++it) {
            if (it != bindings.begin()) out << ',';
            const auto &[key, slot] = *it;
            out << '[' << key.first << ',' << key.second << ',' << slot << ']';
        }
        out << "],\"point_size\":" << std::boolalpha << pointSize << '}';
    }
};

class Compute final : public Diagnostics {
    std::ostringstream records;

    std::ostream &record(const char *kind, const string &name) {
        // Only identifiers enter the stream. Reject control bytes before
        // quoting backslashes and double quotes. Rust checks UTF-8 and types.
        if (std::any_of(name.begin(), name.end(), [](unsigned char c) { return c < 32; }))
            throw std::invalid_argument("invalid compute identifier");
        if (records.tellp() > 0) records << ',';
        return records << std::boolalpha << "{\"kind\":" << std::quoted(kind)
                       << ",\"name\":" << std::quoted(name);
    }

public:
    void OnInputBinding(const string &name, int index) override {
        record("input", name) << ",\"index\":" << index << '}';
    }

    bool OnConstantBuffer(const string &name, size_t bytes, size_t count) override {
        record("cbdecl", name) << ",\"size\":" << bytes << ",\"count\":" << count << '}';
        return true;
    }

    bool OnConstant(const string &name, int offset, SHADER_VARIABLE_TYPE type, int rows,
                    int cols, bool matrix, int arraySize, bool used) override {
        record("const", name) << ",\"offset\":" << offset << ",\"type\":" << int(type)
            << ",\"rows\":" << rows << ",\"cols\":" << cols << ",\"isMatrix\":" << matrix
            << ",\"arraySize\":" << arraySize << ",\"used\":" << used << '}';
        return true;
    }

    void OnConstantBufferBinding(const string &name, int index) override {
        record("cbuffer", name) << ",\"index\":" << index << '}';
    }

    void OnTextureBinding(const string &name, int index, int sampler, bool multisampled,
                          HLSLCC_TEX_DIMENSION dimension, bool writable) override {
        record("texture", name) << ",\"index\":" << index << ",\"sampler\":" << sampler
            << ",\"ms\":" << multisampled << ",\"dim\":" << int(dimension)
            << ",\"uav\":" << writable << '}';
    }

    void OnBufferBinding(const string &name, int index, bool writable) override {
        // The high word holds the optional counter binding.
        record("buffer", name) << ",\"index\":" << uint32_t(index)
                               << ",\"uav\":" << writable << '}';
    }

    void write(std::ostream &out) const { out << '[' << records.str() << ']'; }
};

std::vector<char> readProgram(const char *path) {
    std::ifstream input(path, std::ios::binary | std::ios::ate);
    if (!input || input.tellg() < 32 || input.tellg() > 32 * 1024 * 1024)
        throw std::invalid_argument("invalid DXBC input size");
    std::vector<char> bytes(static_cast<size_t>(input.tellg()));
    if (!input.seekg(0).read(bytes.data(), bytes.size()) || std::memcmp(bytes.data(), "DXBC", 4))
        throw std::invalid_argument("expected a DXBC container");
    uint32_t length;
    std::memcpy(&length, bytes.data() + 24, sizeof(length));
    if (length != bytes.size()) throw std::invalid_argument("inconsistent DXBC container size");
    return bytes;
}

template <typename Stage>
void translate(const char *path, unsigned flags, Stage &reflection) {
    auto program = readProgram(path);
    GLSLShader shader{};
    GlExtensions extensions{};
    GLSLCrossDependencyData interfaces;
    HLSLccSamplerPrecisionInfo precision;
    if (!TranslateHLSLFromMem(program.data(), flags, LANG_METAL, &extensions,
                              &interfaces, precision, reflection, &shader)
        || reflection.failed || shader.sourceCode.empty())
        throw std::runtime_error("HLSLcc could not emit Metal source");
    reflection.write(std::cout);
    std::cout << '\n' << shader.sourceCode << std::flush;
    if (!std::cout) throw std::runtime_error("writing translation result");
}
} // namespace

int main(int argc, char **argv) try {
    if (argc == 3 && string_view(argv[1]) == "compute") {
        Compute kernel;
        translate(argv[2], HLSLCC_FLAG_TRANSLATE_MATRICES | HLSLCC_FLAG_UNIFORM_BUFFER_OBJECT, kernel);
    } else if (argc >= 4 && string_view(argv[1]) == "graphics") {
        Graphics stages;
        string_view mask(argv[3]);
        if (mask.substr(0, 2) != "0x") throw std::invalid_argument("expected hexadecimal flags");
        for (int i = 4; i < argc; ++i) stages.relocate(argv[i]);
        translate(argv[2], number(mask.substr(2), 16) | HLSLCC_FLAG_METAL_DEFAULT_POINT_SIZE, stages);
    } else {
        throw std::invalid_argument("usage: unity-hlslcc compute FILE | graphics FILE 0xFLAGS [CB:REG:LANE:TARGET ...]");
    }
    return 0;
} catch (const std::exception &error) {
    std::cerr << "unity-hlslcc: " << error.what() << '\n';
    return 1;
}

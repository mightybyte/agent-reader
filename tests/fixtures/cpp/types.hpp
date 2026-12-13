// types.hpp — a C++ header exercising declarations.

#pragma once
#include <memory>

#define VERSION 2

namespace app {

typedef int Index;

enum class Mode { Read, Write };

struct Config {
    int timeout;
    bool verbose;
};

class Service {
public:
    Service();
    ~Service();
    void start();
    void stop();
private:
    struct Impl;
    std::unique_ptr<Impl> impl_;
};

} // namespace app

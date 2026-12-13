// example.cpp — a realistic C++ source exercising every reported kind.

#include <iostream>
#include <vector>
#include <string>
#include "local.h"

#define MAX_SIZE 256
#define SQUARE(x) ((x) * (x))

// A namespace containing related types and functions.
namespace geom {

// A 2D point.
struct Point {
    int x;
    int y;

    // A method inside a struct.
    double norm() const {
        return x * x + y * y;
    }
};

// A shape class with methods.
class Shape {
public:
    Shape(int id) : id_(id) {}

    virtual double area() const = 0;
    virtual void describe() const {
        std::cout << "Shape " << id_ << std::endl;
    }

protected:
    int id_;
};

// A circle derived from Shape.
class Circle : public Shape {
public:
    Circle(int id, double r) : Shape(id), radius_(r) {}

    double area() const override {
        return 3.14159 * radius_ * radius_;
    }

private:
    double radius_;
};

// An enum class.
enum class Color { RED, GREEN, BLUE };

// A standalone function inside the namespace.
double distance(const Point &a, const Point &b) {
    return 0.0;
}

} // namespace geom

// A function template.
template <typename T>
T max_value(T a, T b) {
    return a > b ? a : b;
}

// A type alias.
typedef std::vector<int> IntVector;

// A free function.
int main(int argc, char **argv) {
    geom::Circle c(1, 2.0);
    std::cout << c.area() << std::endl;
    return 0;
}

// A method defined outside its class.
void geom::Point::describe() const {
    std::cout << "(" << x << ", " << y << ")" << std::endl;
}

// Example.go — a realistic Go source exercising every reported kind.

package main

import (
	"fmt"
	"os"
)

import "strings"

// A free-standing constant and variable.
const Pi = 3.14159
var greeting = "hello"

// Shape is an interface type.
type Shape interface {
	Area() float64
	Perimeter() float64
}

// Circle is a struct type implementing Shape.
type Circle struct {
	Radius float64
}

// Area returns the area of the circle.
func (c Circle) Area() float64 {
	return Pi * c.Radius * c.Radius
}

// Perimeter returns the circumference.
func (c Circle) Perimeter() float64 {
	return 2 * Pi * c.Radius
}

// Point is a plain struct.
type Point struct {
	X, Y int
}

// Distance is a free function.
func Distance(p1, p2 Point) int {
	dx := p1.X - p2.X
	dy := p1.Y - p2.Y
	return dx*dx + dy*dy
}

// Color is an enum-like type (Go has no enums; iota constants).
type Color int

// Type aliases and defined types.
type Alias = Point
type Named float64

// main is the entry point.
func main() {
	c := Circle{Radius: 5}
	fmt.Println(c.Area())
	fmt.Println(strings.ToUpper(greeting))
	_ = os.Args
}

// A function with generic type parameters.
func Map[T, U any](xs []T, f func(T) U) []U {
	out := make([]U, len(xs))
	for i, x := range xs {
		out[i] = f(x)
	}
	return out
}

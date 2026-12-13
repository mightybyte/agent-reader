// Example.cs — a realistic C# source exercising every reported kind.

using System;
using System.Collections.Generic;
using System.Linq;

namespace App.Models
{
    // A delegate type.
    public delegate void EventHandler(string message);

    // An interface defining a contract.
    public interface IShape
    {
        double Area();
        double Perimeter();
    }

    // A class implementing an interface with methods and properties.
    public class Circle : IShape
    {
        public double Radius { get; set; }
        public string Name { get; }

        public Circle(double radius)
        {
            Radius = radius;
            Name = "circle";
        }

        public double Area()
        {
            return Math.PI * Radius * Radius;
        }

        public double Perimeter()
        {
            return 2 * Math.PI * Radius;
        }

        protected virtual void Draw() { }
    }

    // A struct value type.
    public struct Point
    {
        public int X;
        public int Y;

        public double Distance()
        {
            return Math.Sqrt(X * X + Y * Y);
        }
    }

    // An enumeration.
    public enum Color
    {
        Red,
        Green,
        Blue
    }

    // A static utility class.
    public static class Geometry
    {
        public static double ComputeArea(IShape shape)
        {
            return shape.Area();
        }

        public static int Count { get; private set; }
    }
}

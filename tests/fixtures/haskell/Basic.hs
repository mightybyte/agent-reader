{-# LANGUAGE OverloadedStrings #-}
{-# LANGUAGE LambdaCase #-}

-- | A small module exercising every declaration shape the summarizer knows.
module Demo.Basic
  ( Shape(..)
  , Radius(..)
  , area
  ) where

import Data.List (sort)
import qualified Data.Map.Strict as Map
import "base" Control.Monad (unless)

data Shape
  = Circle Double
  | Rect Double Double
  deriving (Show, Eq)

newtype Radius = Radius Double

type Name = String

type family Rep a

type instance Rep Int = Int

class Describe a where
  describe :: a -> String

instance Describe Shape where
  describe (Circle r) = "circle " <> show r
  describe (Rect w h) = "rect " <> show w <> "x" <> show h

area :: Shape -> Double
area = \case
  Circle r -> pi * r * r
  Rect w h -> w * h

infixl 6 <+>

(<+>) :: Int -> Int -> Int
(<+>) a b = a + b

pattern Origin :: Shape
pattern Origin = Circle 0

foreign import ccall unsafe "math.h sin" c_sin :: Double -> Double

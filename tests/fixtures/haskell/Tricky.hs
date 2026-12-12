{-# LANGUAGE GADTs #-}

module Demo.Tricky where

-- A doc comment that looks like code. None of this is a declaration:
--
-- > data Fake = Fake
-- > class Nope where
-- > instance Nope Int where
--
-- and a string literal next to it:
quoted :: String
quoted = "data NotReal = NotReal"

{- A block comment, nested:

   {- inner data Inner = Inner -}

   still a comment: type Alias = Nope
-}

-- A char literal must not be read as a prime.
primes :: Char -> [Char]
primes x = [x', x]

-- Infix data head: the operator is the declared name.
data a :<|> b = a :<|> b

-- Parenthesised kind signature must not become the name.
data Proxy2 (path :: k) :> (a :: Type)

-- GADT syntax.
data Expr a where
  Lit :: Int -> Expr Int
  Add :: Expr Int -> Expr Int -> Expr Int

-- A multi-line instance head.
instance (Show a, Eq a)
  => Show (Wrap a) where
  show _ = "wrap"

-- A where clause must not split the binding.
compute :: Int -> Int
compute x = go x
  where
    go y = y + 1

-- A column-1 operator continuation joins the previous binding.
table :: [Int] -> [Int]
table xs = map (+ 1)
  xs

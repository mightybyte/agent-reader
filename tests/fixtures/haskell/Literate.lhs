A literate Haskell file in bird style. Only the `>` lines are code.

This prose mentions data Fake = Fake but it is documentation.

> module Demo.Literate where
>
> import Data.List
>
> square :: Int -> Int
> square x = x * x

More prose in between.

> main :: IO ()
> main = print (square 7)

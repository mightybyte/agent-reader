# R summarizer fixture

library(ggplot2)
require(stats)

my_plot <- function(data) {
  ggplot(data, aes(x, y)) + geom_point()
}

analyze <- function(df) {
  summary(df)
}

MAX_ITER <- 100

# fake_func <- function() {}
real_func <- function() { 1 }

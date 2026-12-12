# The argument set is the whole structure this file has: the body is a function
# application that produces no attribute set, so there is nothing to fold the
# signature into and nothing else to report.
{ config, pkgs, ... }:
  builtins.trace "agr: configuring" (mkIf config.services.agr.enable null)

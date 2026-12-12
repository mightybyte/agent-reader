{ config, pkgs, ... }:
  mkIf config.services.agr.enable {
    environment.systemPackages = [ pkgs.agr ];
  }

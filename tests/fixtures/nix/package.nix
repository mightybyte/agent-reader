# The dominant shape in a real corpus: an argument set, then an expression whose
# result is the attribute set. Before this shape was handled, a file like it
# summarised to its signature and nothing else.
{
  lib,
  stdenv,
  fetchgit,
  makeWrapper,
  nodejs_22,
}:

stdenv.mkDerivation (finalAttrs: {
  pname = "agr-fixture";
  version = "0.1.0";

  src = fetchgit {
    url = "https://example.invalid/agr.git";
    rev = "0000000000000000000000000000000000000000";
    hash = "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
  };

  nativeBuildInputs = [
    makeWrapper
    nodejs_22
  ];

  # A shell script, so the escaping rules are exercised in the body too.
  postInstall = ''
    # not a Nix comment
    wrapProgram $out/bin/agr --prefix PATH : ${lib.makeBinPath [ nodejs_22 ]}
    echo 'quotes: ''' >> $out/share/notes
  '';

  meta = with lib; {
    description = "A fixture";
    license = licenses.mit;
    mainProgram = "agr";
    platforms = platforms.unix;
  };
})

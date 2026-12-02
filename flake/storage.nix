# S3-compatible object storage for uploaded images (SeaweedFS S3 gateway).
{
  perSystem =
    { config, pkgs, ... }:
    let
      accessKey = "storykeep";
      secretKey = "storykeep-dev-secret";
      bucket = "storykeep-images";
      s3Port = 8333;

      s3Config = pkgs.writeText "seaweedfs-s3.json" (
        builtins.toJSON {
          identities = [
            {
              name = "storykeep";
              credentials = [ { inherit accessKey secretKey; } ];
              actions = [
                "Admin"
                "Read"
                "Write"
                "List"
                "Tagging"
              ];
            }
          ];
        }
      );
    in
    {
      process-compose.backend-services.services.seaweedfs.s3store = {
        enable = true;
        # 8080 is commonly taken (and is trunk's default), so move the volume server.
        volume.port = 8090;
        filer.enable = true;
        s3 = {
          enable = true;
          port = s3Port;
          config = s3Config;
        };
      };

      devshells.default.env = {
        S3_ENDPOINT = "http://127.0.0.1:${toString s3Port}";
        S3_REGION = "us-east-1";
        S3_ACCESS_KEY = accessKey;
        S3_SECRET_KEY = secretKey;
        S3_BUCKET = bucket;
      };
    };
}

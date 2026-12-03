Fixed N64 backface culling flipping sides with the viewport flip: `G_CULL_BACK` and
`G_CULL_FRONT` now test the winding of the triangle before the viewport maps it to the
screen, so a cart whose viewport mirrors Y no longer draws its whole scene as back faces.
